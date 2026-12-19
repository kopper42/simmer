'use strict';
// Amounts by weight on the recipe page (views/recipe-weights.js, core/weights.js): the toggle
// "By weight" in the Ingredients heading row converts the list and the steps in place,
// marks estimates (core/render.js), is remembered for every recipe, has a "Weight options" menu
// beside it while on ("Liquids", "Small spoon amounts"), says when nothing was weighed,
// names the ingredients it cannot weigh (with "Look up with AI"), goes back on an error and keeps the
// ticks. "Keep these weights" (views/recipe-weights-keep.js) replaces the recipe with the server's
// `cook_as_written` (the stored file with only the converted ingredients changed) and
// `converted_to_weights: true` under the write contract, or opens the editor with a copy.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { detailFromSource, WR } = require('./lib/stub-server.cjs');
const { audit } = require('./lib/a11y.cjs');
after(closeBrowser);

const CAKE_ID = 'c0ffee00-0000-4000-8000-0000000000a1';
const CAKE = '---\ntitle: Cake\nservings: 8\n---\n\nMix @flour{2%cups}(sifted), @sugar{1%cup}, @butter{4%oz}, @milk{1%cup}, @salt{1%tsp} and @eggs{2}.\nFold in @spelt flakes{1%cup}.\n\nBake for ~{30%minutes}.\n';
const BREAD_ID = 'c0ffee00-0000-4000-8000-0000000000a2';
const BREAD = '---\ntitle: Quick bread\n---\n\nStir @flour{3%cups} with @water{1%cup}.\n';
const DRINK_ID = 'c0ffee00-0000-4000-8000-0000000000a3';
const DRINK = '---\ntitle: Warm milk\n---\n\nHeat @milk{2%cups} and @water{1/2%cup}.\n';
const EGGS_ID = 'c0ffee00-0000-4000-8000-0000000000a4';
const EGGS = '---\ntitle: Eggs\n---\n\nBoil @eggs{4} for ~{8%minutes}.\n';
const SPICE_ID = 'c0ffee00-0000-4000-8000-0000000000a5';
const SPICE = '---\ntitle: Spice butter\n---\n\nBeat @butter{1/2%tsp} with @salt{1/4%tsp} and @nutmeg{1%pinch}.\n';

function addAll(stub) {
  stub.addRecipe(detailFromSource({ id: CAKE_ID, path: 'cake.cook', slug: 'cake' }, CAKE));
  stub.addRecipe(detailFromSource({ id: BREAD_ID, path: 'quick-bread.cook', slug: 'quick-bread' }, BREAD));
  stub.addRecipe(detailFromSource({ id: DRINK_ID, path: 'warm-milk.cook', slug: 'warm-milk' }, DRINK));
  stub.addRecipe(detailFromSource({ id: EGGS_ID, path: 'eggs.cook', slug: 'eggs' }, EGGS));
  stub.addRecipe(detailFromSource({ id: SPICE_ID, path: 'spice-butter.cook', slug: 'spice-butter' }, SPICE));
}
/** Open a recipe by id and wait for its title. */
async function open(page, id, title) {
  await page.evaluate((h) => { location.hash = h; }, '#/r/' + id);
  await page.getByRole('heading', { name: title, level: 1 }).waitFor();
}
const scaleReqs = (stub) => stub.log.filter((r) => r.method === 'POST' && /\/scale$/.test(r.path));
/** The toggle "By weight" in the Ingredients heading row. */
const byWeight = (page) => page.getByRole('button', { name: 'By weight', exact: true });
/** The ingredient rows as text, by name. */
const rows = (page) => page.locator('.recipe-panel ul.ingredients > li').evaluateAll((lis) => Object.fromEntries(lis.map((li) => [
  li.querySelector('.ing-name').textContent, li.querySelector('.ing-text').textContent.replace(/\s+/g, ' ').trim()])));
/** The "Weight options" menu button left of the toggle, and its items. */
const optionsBtn = (page) => page.getByRole('button', { name: 'Weight options' });
const liquidsItem = (page) => page.getByRole('menuitemcheckbox', { name: 'Liquids' });
const smallItem = (page) => page.getByRole('menuitemcheckbox', { name: 'Small spoon amounts' });
/** Open the options menu with a click and choose an item; resolves once the menu is closed. */
async function choose(page, item) {
  await optionsBtn(page).click();
  await item(page).click();
  await page.getByRole('menu', { name: 'Weight options' }).waitFor({ state: 'hidden' });
}
/** Wait until no conversion is out (the toggle's spinner gone). */
const settled = (page) => page.locator('.weights-toggle[aria-busy]').waitFor({ state: 'detached' });
const DISCLAIMER = 'Amounts marked ≈ are estimates: a cup of flour weighs about 120 to 150 g, depending on how it is filled.';
const pref = (page) => page.evaluate(() => JSON.parse(localStorage.getItem('simmer-weights') || 'null'));

test('a recipe with nothing to weigh has no toggle', () =>
  withPage({ hash: '#/' }, async ({ page, stub }) => {
    addAll(stub);
    await open(page, EGGS_ID, 'Eggs');
    assert.equal(await page.locator('.weights-toggle').count(), 0);
    assert.equal(await byWeight(page).count(), 0);
    // the choice on: still nothing asked or shown
    await page.evaluate(() => localStorage.setItem('simmer-weights', JSON.stringify({ on: true, what: 'all' })));
    await page.reload();
    await page.getByRole('heading', { name: 'Eggs', level: 1 }).waitFor();
    assert.equal(await byWeight(page).count(), 0);
    assert.equal(scaleReqs(stub).length, 0);
  }));

test('By weight converts the list and the steps in place and marks estimates; pressed again it goes back', () =>
  withPage({ hash: '#/' }, async ({ page, stub }) => {
    addAll(stub);
    await open(page, CAKE_ID, 'Cake');
    const sw = byWeight(page);
    assert.equal(await sw.textContent(), 'By weight');
    assert.equal(await sw.getAttribute('aria-pressed'), 'false');
    // the toggle sits in the heading row, on the line of the title; no row of its own under it
    assert.equal(await page.locator('.recipe-panel > .ing-head > .ing-tools > .weights-control > .weights-toggle').count(), 1);
    assert.equal(await page.locator('.ing-weights, .weights-switch, [role=radiogroup]').count(), 0);
    const [hb, tb] = await Promise.all([page.locator('.ing-head .recipe-section-title').boundingBox(), sw.boundingBox()]);
    assert.ok(Math.abs((hb.y + hb.height / 2) - (tb.y + tb.height / 2)) < 4, 'the toggle is on the line of the title');
    assert.equal(await optionsBtn(page).isVisible(), false, 'the options only while on');
    const h1 = await page.locator('h1').elementHandle();
    await sw.click();
    await page.locator('.weights-disclaimer').waitFor();
    assert.deepEqual(scaleReqs(stub).at(-1).body, { mode: 'linear', weights: 'dry' });
    const r = await rows(page);
    assert.equal(r.flour, '≈about 250 g flour (sifted) from 2 cups');
    assert.equal(r.sugar, '≈about 200 g sugar from 1 cup');
    assert.equal(r.butter, '113 g butter from 4 oz', 'exact: no ≈');
    assert.equal(r.milk, '235 ml milk from 1 cup', 'a liquid stays a volume when only dry ingredients are weighed');
    assert.equal(r.salt, '1 tsp salt');
    assert.equal(r.eggs, '2 eggs');
    // the estimate is explained: "≈" is not read, "about" is; the amount has a title
    assert.equal(await page.locator('li[data-index="0"] .ing-approx').getAttribute('aria-hidden'), 'true');
    assert.match(await page.locator('li[data-index="0"] .qty').getAttribute('title'), /Estimated from the volume/);
    // the steps carry the new amounts
    const chip = page.locator('.recipe-method .chip-ing', { hasText: 'flour' }).first();
    assert.equal((await chip.textContent()).replace(/\s+/g, ' '), '≈about 250 g flour');
    assert.equal(await page.locator('.recipe-method .chip-ing', { hasText: 'butter' }).textContent(), '113 g butter');
    assert.equal(await page.locator('.recipe-method .chip-timer').count(), 1, 'timers stay');
    assert.equal(await page.locator('.weights-disclaimer').count(), 1);
    assert.equal(await page.locator('.weights-disclaimer').textContent(), DISCLAIMER, 'one short line, not the server\'s text');
    // in place: the header is the same node, the focus stays on the toggle, now pressed
    assert.equal(await h1.evaluate((n) => n.isConnected), true);
    assert.equal(await page.evaluate(() => document.activeElement.textContent), 'By weight');
    assert.equal(await sw.getAttribute('aria-pressed'), 'true');
    // under the list: the line about estimates and what is left as written; the settings are in the menu
    assert.deepEqual(await page.locator('.ing-weights-foot > *').evaluateAll((ns) => ns.map((n) => n.className.split(' ')[0])),
      ['weights-disclaimer', 'weights-unknown']);
    assert.equal(await page.locator('.ing-weights-foot').getByRole('button').count(), 0);
    assert.equal(await optionsBtn(page).isVisible(), true);
    assert.deepEqual(await pref(page), { on: true, what: 'dry', small: false });
    // back
    await sw.click();
    await page.locator('.weights-disclaimer').waitFor({ state: 'detached' });
    assert.equal(await optionsBtn(page).isVisible(), false);
    assert.equal(await page.locator('.weights-options').count(), 1, 'hidden, not removed');
    const back = await rows(page);
    assert.equal(back.flour, '2 cups flour (sifted)');
    assert.equal(await page.locator('.ing-from, .ing-approx').count(), 0);
    assert.equal(await page.locator('.recipe-method .chip-ing', { hasText: 'flour' }).first().textContent(), '2 cups flour');
    assert.deepEqual(await pref(page), { on: false, what: 'dry', small: false });
  }));

test('the choice is remembered on another recipe and after a reload, shown without rebuilding the header', () =>
  withPage({ hash: '#/' }, async ({ page, stub }) => {
    addAll(stub);
    await open(page, CAKE_ID, 'Cake');
    await byWeight(page).click();
    await page.locator('.weights-disclaimer').waitFor();
    await open(page, BREAD_ID, 'Quick bread');
    // by weight as soon as the page is there: the conversion came first
    assert.equal((await rows(page)).flour, '≈about 375 g flour from 3 cups');
    assert.equal(await byWeight(page).getAttribute('aria-pressed'), 'true');
    await page.reload();
    await page.getByRole('heading', { name: 'Quick bread', level: 1 }).waitFor();
    assert.equal((await rows(page)).flour, '≈about 375 g flour from 3 cups');
    // a slow answer: the page shows the recipe as written with the switch busy, then only the body changes
    const release = stub.holdScale();
    await open(page, CAKE_ID, 'Cake');
    const h1 = await page.locator('h1').elementHandle();
    assert.equal((await rows(page)).flour, '2 cups flour (sifted)');
    const sw = byWeight(page);
    assert.equal(await sw.getAttribute('aria-busy'), 'true');
    assert.equal(await sw.getAttribute('aria-pressed'), 'true');
    assert.equal(await sw.evaluate((b) => b.classList.contains('is-converting') && getComputedStyle(b, '::before').animationName), 'spin', 'a spinner in the toggle');
    assert.equal(await sw.locator('.icon').isVisible(), false, 'in place of its icon');
    release();
    await page.locator('.weights-disclaimer').waitFor();
    assert.equal((await rows(page)).flour, '≈about 250 g flour (sifted) from 2 cups');
    assert.equal(await h1.evaluate((n) => n.isConnected), true, 'the header was not rebuilt');
    assert.equal(await sw.getAttribute('aria-busy'), null);
    assert.equal(await sw.locator('.icon').isVisible(), true);
  }));

test('an answer for a choice the visitor already left is not shown', () =>
  withPage({ hash: '#/' }, async ({ page, stub }) => {
    addAll(stub);
    await open(page, CAKE_ID, 'Cake');
    const release = stub.holdScale();
    await byWeight(page).click();
    await waitForRequests(stub, 'POST', `/api/recipes/${CAKE_ID}/scale`);
    await byWeight(page).click();
    release();
    await page.waitForTimeout(150);
    assert.equal((await rows(page)).flour, '2 cups flour (sifted)');
    assert.equal(await page.locator('.weights-disclaimer').count(), 0);
  }));

test('the options menu shows only while on, left of the toggle, which does not move when it comes', () =>
  withPage({ hash: '#/' }, async ({ page, stub }) => {
    addAll(stub);
    await open(page, CAKE_ID, 'Cake');
    const sw = byWeight(page);
    const before = await sw.boundingBox();
    assert.equal(await page.locator('.weights-options-wrap').evaluate((n) => n.hidden), true, 'hidden while off');
    await sw.click();
    await page.locator('.weights-disclaimer').waitFor();
    const [ob, after] = await Promise.all([optionsBtn(page).boundingBox(), sw.boundingBox()]);
    assert.deepEqual(after, before, 'the toggle stays where it was');
    assert.ok(ob.x + ob.width <= after.x + 0.5, 'the options button is left of the toggle');
    const btn = optionsBtn(page);
    assert.equal(await btn.getAttribute('title'), 'Weight options');
    assert.equal(await btn.getAttribute('aria-haspopup'), 'menu');
    assert.equal(await btn.locator('.icon').count(), 1);
    assert.equal((await btn.textContent()).trim(), '', 'icon only');
    await btn.click();
    const menu = page.getByRole('menu', { name: 'Weight options' });
    await menu.waitFor();
    assert.deepEqual(await menu.locator('[role^=menuitem]').evaluateAll((ns) => ns.map((n) => [n.getAttribute('role'), n.textContent, n.getAttribute('aria-checked')])),
      [['menuitemcheckbox', 'Liquids', 'false'], ['menuitemcheckbox', 'Small spoon amounts', 'false']]);
    assert.equal(await page.locator('.weights-small-hint').isVisible(), false, 'the note only while small amounts are ticked');
    await page.keyboard.press('Escape');
    await menu.waitFor({ state: 'hidden' });
    // turned off with the menu's button focused nowhere: it goes away
    await sw.click();
    await page.locator('.weights-disclaimer').waitFor({ state: 'detached' });
    assert.equal(await btn.isVisible(), false);
  }));

test('"Liquids" weighs liquids too and is unticked again; the focus goes back to the menu button', () =>
  withPage({ hash: '#/' }, async ({ page, stub }) => {
    addAll(stub);
    await open(page, CAKE_ID, 'Cake');
    await byWeight(page).click();
    await page.locator('.weights-disclaimer').waitFor();
    await choose(page, liquidsItem);
    await page.waitForFunction(() => /245 g/.test(document.querySelector('.recipe-panel li[data-index="3"]').textContent));
    assert.deepEqual(scaleReqs(stub).at(-1).body, { mode: 'linear', weights: 'all' });
    assert.equal((await rows(page)).milk, '≈about 245 g milk from 1 cup');
    assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Weight options', 'the focus is back on the menu button');
    assert.deepEqual(await pref(page), { on: true, what: 'all', small: false });
    await settled(page);
    await optionsBtn(page).click();
    assert.equal(await liquidsItem(page).getAttribute('aria-checked'), 'true', 'ticked the next time');
    assert.equal(await liquidsItem(page).locator('.menu-check .icon').count(), 1);
    await liquidsItem(page).click();
    await page.waitForFunction(() => /235 ml/.test(document.querySelector('.recipe-panel li[data-index="3"]').textContent));
    assert.deepEqual(scaleReqs(stub).at(-1).body, { mode: 'linear', weights: 'dry' });
    assert.deepEqual(await pref(page), { on: true, what: 'dry', small: false });
    await optionsBtn(page).click();
    assert.equal(await liquidsItem(page).getAttribute('aria-checked'), 'false');
    assert.equal(await liquidsItem(page).locator('.menu-check .icon').count(), 0);
  }));

test('with nothing to weigh a line says so, and "Weigh liquids too" weighs liquids as the menu does', () =>
  withPage({ hash: '#/' }, async ({ page, stub }) => {
    addAll(stub);
    await open(page, DRINK_ID, 'Warm milk');
    await byWeight(page).click();
    const line = page.locator('.ing-weights-foot > .weights-none');
    await line.waitFor();
    assert.equal(await line.textContent(), 'No dry ingredient here is measured by volume. Weigh liquids too');
    assert.equal(await line.evaluate((n) => n.matches('.small.no-print')), true);
    assert.equal(await page.locator('.weights-keep, .weights-disclaimer').count(), 0);
    const link = line.getByRole('button', { name: 'Weigh liquids too' });
    await link.focus();
    await link.press('Enter');
    await page.waitForFunction(() => /490 g/.test(document.querySelector('.recipe-panel li[data-index="0"]').textContent));
    assert.deepEqual(scaleReqs(stub).at(-1).body, { mode: 'linear', weights: 'all' });
    assert.deepEqual(await pref(page), { on: true, what: 'all', small: false });
    assert.equal(await line.count(), 0, 'the line goes away');
    assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Weight options', 'the focus is not lost');
    await optionsBtn(page).click();
    assert.equal(await liquidsItem(page).getAttribute('aria-checked'), 'true', 'the menu agrees');
    await page.keyboard.press('Escape');
    // liquids weighed and still nothing: no link
    await choose(page, smallItem);
    await open(page, SPICE_ID, 'Spice butter');
    await page.locator('.weights-disclaimer, .weights-none').first().waitFor();
    await choose(page, smallItem);
    await line.filter({ hasText: 'Nothing here' }).waitFor();
    assert.equal(await line.textContent(), 'Nothing here can be weighed, liquids included.');
    assert.equal(await line.getByRole('button').count(), 0);
  }));

test('"Small spoon amounts" weighs teaspoons to two significant figures, is remembered, and offers the toggle for teaspoons alone', () =>
  withPage({ hash: '#/' }, async ({ page, stub }) => {
    addAll(stub);
    // teaspoons alone: no toggle while small amounts are not chosen
    await open(page, SPICE_ID, 'Spice butter');
    assert.equal(await byWeight(page).count(), 0);
    await open(page, CAKE_ID, 'Cake');
    await byWeight(page).click();
    await page.locator('.weights-disclaimer').waitFor();
    assert.equal((await rows(page)).salt, '1 tsp salt', 'below a tablespoon: as written');
    await optionsBtn(page).click();
    assert.equal(await smallItem(page).getAttribute('aria-checked'), 'false');
    assert.equal(await page.locator('.weights-small-hint').isVisible(), false);
    assert.equal(await smallItem(page).getAttribute('aria-describedby'), null);
    await smallItem(page).click();
    await page.waitForFunction(() => /6 g/.test(document.querySelector('.recipe-panel li[data-index="4"]').textContent));
    assert.deepEqual(scaleReqs(stub).at(-1).body, { mode: 'linear', weights: 'dry', small_amounts: true });
    assert.equal((await rows(page)).salt, '≈about 6 g salt from 1 tsp');
    assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Weight options', 'the focus is back on the menu button');
    assert.deepEqual(await pref(page), { on: true, what: 'dry', small: true });
    // the next time the menu opens: ticked, with the note under it, which is no item of its own
    await settled(page);
    await optionsBtn(page).click();
    assert.equal(await smallItem(page).getAttribute('aria-checked'), 'true');
    const hint = page.locator('.weights-small-hint');
    assert.equal(await hint.isVisible(), true);
    assert.equal(await hint.textContent(), 'Teaspoons are then shown as fine as 0.38 g; a scale that reads 0.1 g or finer helps. Pinches and dashes stay as written.');
    assert.equal(await hint.evaluate((n) => n.previousElementSibling.textContent), 'Small spoon amounts');
    assert.equal(await smallItem(page).getAttribute('aria-describedby'), await hint.getAttribute('id'));
    assert.equal(await page.getByRole('menu', { name: 'Weight options' }).locator('[role^=menuitem]').count(), 2);
    await page.keyboard.press('Escape');
    // remembered: the teaspoons-only recipe now has the toggle, on, with tenths of a gram; a pinch stays
    await open(page, SPICE_ID, 'Spice butter');
    await page.waitForFunction(() => /1\.5 g/.test(document.querySelector('.recipe-panel li[data-index="1"]')?.textContent || ''));
    assert.equal(await byWeight(page).getAttribute('aria-pressed'), 'true');
    const r = await rows(page);
    assert.match(r.butter, /^≈about 2\.4 g butter from /);
    assert.equal(r.nutmeg, '1 pinch nutmeg');
    // unticked: the request goes without small_amounts and the amounts are back as written
    await choose(page, smallItem);
    await page.waitForFunction(() => !/ g/.test(document.querySelector('.recipe-panel li[data-index="1"]').textContent));
    assert.deepEqual(scaleReqs(stub).at(-1).body, { mode: 'linear', weights: 'dry' });
    assert.deepEqual(await pref(page), { on: true, what: 'dry', small: false });
    await settled(page);
    await optionsBtn(page).click();
    assert.equal(await smallItem(page).getAttribute('aria-checked'), 'false');
    assert.equal(await page.locator('.weights-small-hint').isVisible(), false);
  }));

test('the menu works by keyboard and both choices are kept across a reload', () =>
  withPage({ hash: '#/' }, async ({ page, stub }) => {
    addAll(stub);
    await open(page, CAKE_ID, 'Cake');
    await byWeight(page).focus();
    await page.keyboard.press('Enter');
    await page.locator('.weights-disclaimer').waitFor();
    // the menu button is before the toggle in the tab order
    await page.keyboard.press('Shift+Tab');
    const btn = optionsBtn(page);
    assert.equal(await btn.evaluate((n) => n === document.activeElement), true);
    assert.equal(await btn.evaluate((n) => getComputedStyle(n, '::after').outlineStyle), 'solid', 'a focus ring for the keyboard');
    await page.keyboard.press('Enter');
    assert.equal(await liquidsItem(page).evaluate((n) => n === document.activeElement), true, 'opens on its first item');
    await page.keyboard.press('ArrowDown');
    assert.equal(await smallItem(page).evaluate((n) => n === document.activeElement), true, 'the note is passed by');
    await page.keyboard.press('ArrowDown');
    assert.equal(await liquidsItem(page).evaluate((n) => n === document.activeElement), true);
    await page.keyboard.press('Space');
    await page.getByRole('menu', { name: 'Weight options' }).waitFor({ state: 'hidden' });
    assert.equal(await btn.evaluate((n) => n === document.activeElement), true);
    assert.equal(await btn.evaluate((n) => getComputedStyle(n, '::after').outlineStyle), 'solid', 'still by keyboard: the ring stays');
    await settled(page);
    await page.keyboard.press('ArrowDown');
    await page.keyboard.press('End');
    assert.equal(await smallItem(page).evaluate((n) => n === document.activeElement), true);
    await page.keyboard.press('Enter');
    await page.getByRole('menu', { name: 'Weight options' }).waitFor({ state: 'hidden' });
    await settled(page);
    assert.deepEqual(scaleReqs(stub).at(-1).body, { mode: 'linear', weights: 'all', small_amounts: true });
    // Escape closes without a change
    await page.keyboard.press('Enter');
    await page.keyboard.press('Escape');
    await page.getByRole('menu', { name: 'Weight options' }).waitFor({ state: 'hidden' });
    assert.equal(await btn.evaluate((n) => n === document.activeElement), true);
    // a click leaves no ring behind
    await choose(page, liquidsItem);
    assert.equal(await btn.evaluate((n) => [n === document.activeElement, getComputedStyle(n, '::after').outlineStyle]).then((x) => x.join()), 'true,none');
    // opened by a click and closed with Escape: the keyboard brings the ring back
    await optionsBtn(page).click();
    await page.keyboard.press('Escape');
    assert.equal(await btn.evaluate((n) => [n === document.activeElement, getComputedStyle(n, '::after').outlineStyle]).then((x) => x.join()), 'true,solid');
    await settled(page);
    await choose(page, liquidsItem);
    await settled(page);
    // kept: after a reload the page opens by weight with both, and the menu shows them ticked
    const n = scaleReqs(stub).length;
    await page.reload();
    await page.getByRole('heading', { name: 'Cake', level: 1 }).waitFor();
    await page.locator('.weights-disclaimer').waitFor();
    assert.deepEqual(scaleReqs(stub).slice(n).at(-1).body, { mode: 'linear', weights: 'all', small_amounts: true });
    await optionsBtn(page).click();
    assert.equal(await liquidsItem(page).getAttribute('aria-checked'), 'true');
    assert.equal(await smallItem(page).getAttribute('aria-checked'), 'true');
    assert.equal(await page.locator('.weights-small-hint').isVisible(), true);
  }));

test('plain kosher salt stays as written with the weight in each brand, on the page and in cook mode', () =>
  withPage({ hash: '#/' }, async ({ page, stub }) => {
    const id = 'c0ffee00-0000-4000-8000-0000000000a6';
    stub.addRecipe(detailFromSource({ id, path: 'rub.cook', slug: 'rub' }, '---\ntitle: Rub\n---\n\nMix @kosher salt{2%tsp} and @sugar{1%cup}.\n'));
    await page.evaluate(() => localStorage.setItem('simmer-weights', JSON.stringify({ on: true, what: 'dry', small: true })));
    await open(page, id, 'Rub');
    await page.locator('.ing-brands').waitFor();
    assert.equal((await rows(page))['kosher salt'], '2 tsp kosher salt by brand: Diamond Crystal ≈ 5.6 g · Morton ≈ 9.6 g');
    assert.equal(await page.locator('.weights-unknown').count(), 0, 'not offered as unknown');
    await page.evaluate((h) => { location.hash = h; }, '#/r/' + id + '/cook');
    await page.locator('.ing-brands').first().waitFor();
    assert.match(await page.locator('.ing-brands').first().textContent(), /Diamond Crystal ≈ 5\.6 g · Morton ≈ 9\.6 g/);
  }));

test('ingredients the table does not know are named; "Look up with AI" asks once with the wait estimate', async () => {
  // logged out: named, no lookup
  await withPage({ hash: '#/' }, async ({ page, stub }) => {
    addAll(stub);
    await open(page, CAKE_ID, 'Cake');
    await byWeight(page).click();
    await page.locator('.weights-unknown').waitFor();
    assert.equal(await page.locator('.weights-unknown').textContent(), 'Not in the weight table, so left as written: spelt flakes.');
    assert.equal(await page.getByRole('button', { name: 'Look up with AI' }).count(), 0);
  });
  // without smart scaling: no lookup either
  await withPage({ hash: '#/', login: 'alice', stub: { ai: { smart_scale: false } } }, async ({ page, stub }) => {
    addAll(stub);
    await open(page, CAKE_ID, 'Cake');
    await byWeight(page).click();
    await page.locator('.weights-unknown').waitFor();
    assert.equal(await page.getByRole('button', { name: 'Look up with AI' }).count(), 0);
  });
  await withPage({ hash: '#/', login: 'alice' }, async ({ page, stub }) => {
    addAll(stub);
    stub.densityAnswers['spelt flakes'] = { density: 0.4, liquid: false };
    await open(page, CAKE_ID, 'Cake');
    await byWeight(page).click();
    const btn = page.getByRole('button', { name: 'Look up with AI' });
    await btn.waitFor();
    const release = stub.holdScale();
    await btn.click();
    await page.locator('.weights-lookup .busy-line').waitFor();
    const [status] = await waitForRequests(stub, 'GET', '/api/ai/status');
    assert.equal(status.query.task, 'weights');
    release();
    await page.locator('.weights-lookup').waitFor({ state: 'detached' });
    assert.deepEqual(scaleReqs(stub).at(-1).body, { mode: 'linear', weights: 'dry', lookup: true });
    assert.deepEqual(stub.lookups, [['spelt flakes']]);
    assert.equal((await rows(page))['spelt flakes'], '≈about 95 g spelt flakes from 1 cup');
    assert.equal(await page.locator('.weights-unknown').count(), 0);
  });
  // the model cannot place it: said so, no second lookup
  await withPage({ hash: '#/', login: 'alice' }, async ({ page, stub }) => {
    addAll(stub);
    await open(page, CAKE_ID, 'Cake');
    await byWeight(page).click();
    await page.getByRole('button', { name: 'Look up with AI' }).click();
    await page.locator('.weights-unknown', { hasText: 'could not place' }).waitFor();
    assert.equal(await page.locator('.weights-unknown').textContent(), 'The model could not place this ingredient, so it is left as written: spelt flakes.');
    assert.equal(await page.getByRole('button', { name: 'Look up with AI' }).count(), 0);
    assert.equal(await page.evaluate(() => document.activeElement.className), 'weights-unknown small no-print');
  });
});

test('an error turns the toggle off and says so under the heading', () =>
  withPage({ hash: '#/', allowHttp: [500] }, async ({ page, stub }) => {
    addAll(stub);
    await open(page, CAKE_ID, 'Cake');
    stub.override('POST', `/api/recipes/${CAKE_ID}/scale`, 500, { error: { code: 'internal', message: 'The weight table could not be read.' } });
    await byWeight(page).click();
    const err = page.locator('.recipe-panel > .ing-head + .weights-error .banner');
    await err.waitFor();
    assert.match(await err.textContent(), /Could not show the amounts by weight/);
    assert.match(await err.textContent(), /The weight table could not be read\./);
    assert.equal(await byWeight(page).getAttribute('aria-pressed'), 'false');
    assert.equal((await rows(page)).flour, '2 cups flour (sifted)');
    assert.deepEqual(await pref(page), { on: false, what: 'dry', small: false });
    // trying again works and clears the message
    await byWeight(page).click();
    await page.locator('.weights-disclaimer').waitFor();
    assert.equal(await err.count(), 0);
  }));

test('the focus ring of the toggle is around its chip and only for the keyboard', () =>
  withPage({ hash: '#/' }, async ({ page, stub }) => {
    addAll(stub);
    await open(page, CAKE_ID, 'Cake');
    const sw = byWeight(page);
    const ring = () => sw.evaluate((n) => ({
      focused: document.activeElement === n, pointer: n.classList.contains('by-pointer'),
      own: getComputedStyle(n).outlineStyle, chip: getComputedStyle(n, '::after').outlineStyle }));
    await sw.click();
    await page.locator('.weights-disclaimer').waitFor();
    assert.deepEqual(await ring(), { focused: true, pointer: true, own: 'none', chip: 'none' }, 'no ring after a click');
    // the keyboard brings the ring back, around the chip
    await page.keyboard.press('Shift+Tab');
    await page.keyboard.press('Tab');
    assert.deepEqual(await ring(), { focused: true, pointer: false, own: 'none', chip: 'solid' });
    await page.keyboard.press('Enter');
    await page.locator('.weights-disclaimer').waitFor({ state: 'detached' });
    assert.deepEqual(await ring(), { focused: true, pointer: false, own: 'none', chip: 'solid' }, 'used by keyboard: the ring stays');
  }));

test('ticks survive the toggle both ways', () =>
  withPage({ hash: '#/' }, async ({ page, stub }) => {
    addAll(stub);
    await open(page, CAKE_ID, 'Cake');
    await page.locator('.recipe-panel li[data-index="0"] input[type=checkbox]').check();
    await page.locator('.recipe-panel li[data-index="2"] input[type=checkbox]').check();
    await byWeight(page).click();
    await page.locator('.weights-disclaimer').waitFor();
    const ticked = () => page.locator('.recipe-panel li').evaluateAll((lis) => lis.filter((li) => li.querySelector('input').checked).map((li) => li.dataset.index));
    assert.deepEqual(await ticked(), ['0', '2']);
    assert.equal(await page.locator('.tick-count').textContent(), '2 of 7 ticked');
    // a tick made by weight is kept as written
    await page.locator('.recipe-panel li[data-index="1"] input[type=checkbox]').check();
    assert.equal(await page.locator('.tick-count').textContent(), '3 of 7 ticked');
    await byWeight(page).click();
    await page.locator('.weights-disclaimer').waitFor({ state: 'detached' });
    assert.deepEqual(await ticked(), ['0', '1', '2']);
    await page.getByRole('button', { name: 'Clear ticks' }).click();
    assert.deepEqual(await ticked(), []);
  }));

/** Log in as alice, open the cake by weight and the keep sheet. */
async function openKeep(page, stub) {
  addAll(stub);
  await open(page, CAKE_ID, 'Cake');
  await byWeight(page).click();
  await page.getByRole('button', { name: 'Keep these weights' }).click();
  const d = page.getByRole('dialog', { name: 'Keep the weights of “Cake”' });
  await d.waitFor();
  return d;
}

test('Keep these weights: the sheet explains, shows the diff and replaces the recipe with converted_to_weights', () =>
  withPage({ hash: '#/', login: 'alice' }, async ({ page, stub }) => {
    const d = await openKeep(page, stub);
    const text = await d.textContent();
    assert.match(text, /The amounts of “Cake” are written by weight, as shown on the page\./);
    assert.match(text, /Each estimate keeps the volume it replaced as a note, as in “250 g flour \(2 cups\)”\. Estimates depend on how a cup is filled\./);
    assert.match(text, /The current version stays in the recipe’s history and can be restored from there\./);
    const diff = await d.locator('.weights-keep-diff').textContent();
    assert.match(diff, /Mix @flour\{2%cups\}\(sifted\)/);
    assert.match(diff, /Mix @flour\{250%g\}\(2 cups, sifted\), @sugar\{200%g\}\(1 cup\), @butter\{113%g\}/);
    assert.deepEqual(await d.locator('.dialog-foot .btn').allTextContents(), ['Cancel', 'Save as a copy', 'Replace']);
    const before = stub.recipes.get(CAKE_ID).blob_sha;
    await d.getByRole('button', { name: 'Replace' }).click();
    await page.locator('.toast', { hasText: 'is now written by weight' }).waitFor();
    assert.equal(await page.locator('.toast-msg').last().textContent(), '“Cake” is now written by weight. The earlier version is in History.');
    const [put] = await waitForRequests(stub, 'PUT', `/api/recipes/${CAKE_ID}`);
    assert.deepEqual(Object.keys(put.body).sort(), ['converted_to_weights', 'cook', 'expected_revision']);
    assert.equal(put.body.converted_to_weights, true);
    assert.equal(put.body.expected_revision, before);
    assert.equal(put.headers['if-match'], `"${before}"`);
    assert.ok(put.headers['idempotency-key']);
    assert.match(put.body.cook, /^---\ntitle: Cake\nservings: 8\n---\n\nMix @flour\{250%g\}\(2 cups, sifted\)/);
    assert.match(put.body.cook, /Bake for ~\{30%minutes\}\./);
    assert.equal(stub.histories.get(CAKE_ID)[0].subject, 'Convert recipe amounts to weights: Cake');
    // the page shows the saved recipe; the toggle stays on, with nothing more to convert
    await page.waitForFunction(() => /250 g flour \(2 cups, sifted\)/.test(document.querySelector('.recipe-panel li[data-index="0"]').textContent));
    assert.equal(await d.count(), 0);
    assert.equal(await byWeight(page).getAttribute('aria-pressed'), 'true');
    await page.locator('.ing-weights-foot .weights-unknown').waitFor();
    assert.equal(await page.getByRole('button', { name: 'Keep these weights' }).count(), 0, 'nothing left to keep');
  }));

test('Keep these weights: a recipe changed since the page was loaded is not replaced', () =>
  withPage({ hash: '#/', login: 'alice', allowHttp: [409] }, async ({ page, stub }) => {
    const d = await openKeep(page, stub);
    // someone else edits the recipe meanwhile
    stub.addRecipe(detailFromSource({ id: CAKE_ID, path: 'cake.cook', slug: 'cake' }, CAKE.replace('Bake for', 'Bake in a tin for')));
    await d.getByRole('button', { name: 'Replace' }).click();
    const b = d.locator('.weights-keep-status .banner');
    await b.waitFor();
    assert.match(await b.textContent(), /Not replaced/);
    assert.match(await b.textContent(), /“Cake” was changed since this page was loaded/);
    assert.equal(await d.getByRole('button', { name: 'Replace' }).isVisible(), false);
    assert.deepEqual(await d.locator('.dialog-foot .btn:visible').allTextContents(), ['Close', 'Save as a copy']);
    assert.equal(stub.histories.get(CAKE_ID)?.[0]?.subject === 'Convert recipe amounts to weights: Cake', false);
    await b.getByRole('button', { name: 'Reload' }).click();
    await d.waitFor({ state: 'detached' });
    await page.locator('.recipe-method', { hasText: 'Bake in a tin for' }).waitFor();
  }));

test('Keep these weights: a server that is busy keeps the sheet open to try again with the same key', () =>
  withPage({ hash: '#/', login: 'alice', allowHttp: [409] }, async ({ page, stub }) => {
    const d = await openKeep(page, stub);
    stub.override('PUT', `/api/recipes/${CAKE_ID}`, WR.update_remote_busy.status, WR.update_remote_busy.body);
    await d.getByRole('button', { name: 'Replace' }).click();
    await d.locator('.weights-keep-status .banner', { hasText: 'trying again is safe' }).waitFor();
    await d.getByRole('button', { name: 'Replace' }).click();
    await page.locator('.toast', { hasText: 'is now written by weight' }).waitFor();
    const puts = stub.log.filter((r) => r.method === 'PUT');
    assert.equal(puts.length, 2);
    assert.equal(puts[0].headers['idempotency-key'], puts[1].headers['idempotency-key']);
  }));

test('Save as a copy opens the editor with the grams, as a new recipe and not a variation', () =>
  withPage({ hash: '#/', login: 'alice' }, async ({ page, stub }) => {
    const d = await openKeep(page, stub);
    await d.getByRole('button', { name: 'Save as a copy' }).click();
    await page.getByRole('heading', { name: 'New recipe' }).waitFor();
    assert.equal(await page.inputValue('input[name=title]'), 'Cake (by weight)');
    const body = await page.inputValue('textarea[name=body]');
    assert.match(body, /@flour\{250%g\}\(2 cups, sifted\)/);
    assert.match(body, /@butter\{113%g\}/);
    const notice = await page.locator('.banner', { hasText: 'copy of' }).first().textContent();
    assert.match(notice, /This is a copy of “Cake” by weight\./);
    assert.match(notice, /estimates/, 'the disclaimer is a thing to check');
    assert.equal(await page.locator('.editor-variation-text').count(), 0, 'no "Variation of" row');
    assert.equal(stub.log.filter((r) => r.method === 'PUT').length, 0);
    await page.getByRole('button', { name: 'Save recipe' }).first().click();
    await page.getByRole('heading', { name: 'Cake (by weight)', level: 1 }).waitFor();
    const [post] = await waitForRequests(stub, 'POST', '/api/recipes');
    assert.doesNotMatch(JSON.stringify(post.body), /adapted_from/);
  }));

// not in the writer's standard form: a `>>` line after the front matter, a block comment, `@pepper{}`
// and `0.5 cup`
const ODD_ID = 'c0ffee00-0000-4000-8000-0000000000a5';
const ODD = '---\ntitle: Odd cake\n---\n\n>> servings: 4\n\nMix @flour{0.5%cup} with @sugar{1%cup} and @pepper{}.\n[- keep the oven door shut -]\nBake for ~{20%minutes}.\n';
const ODD_KEPT = ODD.replace('@flour{0.5%cup}', '@flour{65%g}(0.5 cup)').replace('@sugar{1%cup}', '@sugar{200%g}(1 cup)');

/** Log in, open the odd cake by weight and its keep sheet. */
async function openOddKeep(page, stub) {
  stub.addRecipe(detailFromSource({ id: ODD_ID, path: 'odd-cake.cook', slug: 'odd-cake' }, ODD));
  await open(page, ODD_ID, 'Odd cake');
  await byWeight(page).click();
  await page.getByRole('button', { name: 'Keep these weights' }).click();
  const d = page.getByRole('dialog', { name: 'Keep the weights of “Odd cake”' });
  await d.waitFor();
  return d;
}

test('Keep these weights: Replace sends the stored file with only the converted ingredients changed', () =>
  withPage({ hash: '#/', login: 'alice' }, async ({ page, stub }) => {
    const d = await openOddKeep(page, stub);
    const [scale] = scaleReqs(stub);
    assert.equal(stub.scale(ODD_ID, scale.body, null).body.cook_as_written, ODD_KEPT, 'the stub answers the file as it is');
    assert.match(await d.textContent(), /Nothing else in the recipe changes\./);
    assert.equal(await d.locator('.weights-keep-nofile').count(), 0);
    // only the one changed line in the diff
    assert.deepEqual(await d.locator('.weights-keep-diff .diff-add').allTextContents(), ['+Mix @flour{65%g}(0.5 cup) with @sugar{200%g}(1 cup) and @pepper{}.\n']);
    assert.deepEqual(await d.locator('.weights-keep-diff .diff-del').allTextContents(), ['-Mix @flour{0.5%cup} with @sugar{1%cup} and @pepper{}.\n']);
    await d.getByRole('button', { name: 'Replace' }).click();
    await page.locator('.toast', { hasText: 'is now written by weight' }).waitFor();
    const [put] = await waitForRequests(stub, 'PUT', `/api/recipes/${ODD_ID}`);
    assert.equal(put.body.cook, ODD_KEPT);
    assert.equal(put.body.converted_to_weights, true);
  }));

test('Keep these weights: without cook_as_written there is no Replace, the sheet says why, and a copy still works', () =>
  withPage({ hash: '#/', login: 'alice' }, async ({ page, stub }) => {
    stub.override('POST', `/api/recipes/${CAKE_ID}/scale`, 200, (entry) => ({ ...stub.scale(CAKE_ID, entry.body, null).body, cook_as_written: null }), 10);
    const d = await openKeep(page, stub);
    assert.deepEqual(await d.locator('.dialog-foot .btn').allTextContents(), ['Cancel', 'Save as a copy']);
    assert.equal(await d.locator('.weights-keep-nofile').textContent(),
      'The amounts could not be written into this recipe’s file without changing other parts of it, so you can save a copy instead.');
    assert.equal(await d.locator('.weights-keep-diff').count(), 0);
    await d.getByRole('button', { name: 'Save as a copy' }).click();
    await page.getByRole('heading', { name: 'New recipe' }).waitFor();
    assert.equal(await page.inputValue('input[name=title]'), 'Cake (by weight)');
    assert.match(await page.inputValue('textarea[name=body]'), /@flour\{250%g\}\(2 cups, sifted\)/);
    assert.equal(stub.log.filter((r) => r.method === 'PUT').length, 0);
  }));

test('Save as a copy takes its steps from cook_as_written when there is one', () =>
  withPage({ hash: '#/', login: 'alice' }, async ({ page, stub }) => {
    const d = await openOddKeep(page, stub);
    await d.getByRole('button', { name: 'Save as a copy' }).click();
    await page.getByRole('heading', { name: 'New recipe' }).waitFor();
    assert.equal(await page.inputValue('input[name=title]'), 'Odd cake (by weight)');
    const body = await page.inputValue('textarea[name=body]');
    assert.match(body, /Mix @flour\{65%g\}\(0\.5 cup\) with @sugar\{200%g\}\(1 cup\) and @pepper\{\}\.\n\[- keep the oven door shut -\]/);
  }));

test('what a visitor sees by their rights: the toggle for everyone, Keep for who may change or add', async () => {
  // logged out: converts, nothing to keep
  await withPage({ hash: '#/' }, async ({ page, stub }) => {
    addAll(stub);
    await open(page, CAKE_ID, 'Cake');
    await byWeight(page).click();
    await page.locator('.weights-disclaimer').waitFor();
    assert.equal(await page.getByRole('button', { name: 'Keep these weights' }).count(), 0);
  });
  // may add, not change: a copy only
  await withPage({ hash: '#/', login: 'alice', stub: { access: { levels: { modify: 'admin' } } } }, async ({ page, stub }) => {
    addAll(stub);
    await open(page, CAKE_ID, 'Cake');
    await byWeight(page).click();
    await page.getByRole('button', { name: 'Keep these weights' }).click();
    const d = page.getByRole('dialog', { name: 'Copy “Cake” by weight' });
    await d.waitFor();
    assert.deepEqual(await d.locator('.dialog-foot .btn').allTextContents(), ['Cancel', 'Save as a copy']);
    assert.match(await d.textContent(), /A copy of “Cake” is made with the amounts by weight/);
  });
  // may change, not add: Replace only
  await withPage({ hash: '#/', login: 'alice', stub: { access: { levels: { add: 'admin' } } } }, async ({ page, stub }) => {
    const d = await openKeep(page, stub);
    assert.deepEqual(await d.locator('.dialog-foot .btn').allTextContents(), ['Cancel', 'Replace']);
  });
  // neither: no button
  await withPage({ hash: '#/', login: 'alice', stub: { access: { levels: { add: 'admin', modify: 'admin' } } } }, async ({ page, stub }) => {
    addAll(stub);
    await open(page, CAKE_ID, 'Cake');
    await byWeight(page).click();
    await page.locator('.weights-disclaimer').waitFor();
    assert.equal(await page.getByRole('button', { name: 'Keep these weights' }).count(), 0);
  });
});

test('printing shows the amounts by weight and the line about estimates, not the toggle or its menu', () =>
  withPage({ hash: '#/' }, async ({ page, stub }) => {
    addAll(stub);
    await open(page, CAKE_ID, 'Cake');
    await byWeight(page).click();
    await page.locator('.weights-disclaimer').waitFor();
    await page.emulateMedia({ media: 'print' });
    assert.equal(await byWeight(page).isVisible(), false);
    assert.equal(await optionsBtn(page).isVisible(), false);
    assert.equal(await page.locator('.weights-disclaimer').isVisible(), true);
    assert.equal(await page.locator('.weights-unknown').isVisible(), false);
    assert.match(await page.locator('.recipe-panel li[data-index="0"]').innerText(), /250 g/);
    await page.emulateMedia({ media: 'screen' });
  }));

test('the toggle on, both choices of what is weighed, the options menu and the keep sheet pass the accessibility checks', () =>
  withPage({ hash: '#/', login: 'alice' }, async ({ page, stub }) => {
    addAll(stub);
    await open(page, CAKE_ID, 'Cake');
    await byWeight(page).click();
    await page.getByRole('button', { name: 'Look up with AI' }).waitFor();
    assert.deepEqual(await audit(page), []);
    await choose(page, liquidsItem);
    await choose(page, smallItem);
    await settled(page);
    assert.deepEqual(await audit(page), []);
    await optionsBtn(page).click();
    await page.locator('.weights-small-hint').waitFor();
    await page.waitForTimeout(300); // the menu's opening animation
    assert.deepEqual(await audit(page), []);
    await page.keyboard.press('Escape');
    await page.getByRole('button', { name: 'Keep these weights' }).click();
    await page.getByRole('dialog', { name: 'Keep the weights of “Cake”' }).locator('.history-diff').waitFor();
    await page.waitForTimeout(300); // the sheet's opening transition
    assert.deepEqual(await audit(page), []);
  }));

/**
 * The heading row of the Ingredients panel: whether anything in it leaves the panel (the tools may
 * reach into its padding by their own small negative margin, not past it), overlaps the title or
 * goes to a second line.
 */
const headFits = (page) => page.locator('.recipe-panel > .ing-head').evaluate((h) => {
  const panel = h.closest('.recipe-panel');
  const pb = panel.getBoundingClientRect();
  const inner = { left: pb.left + panel.clientLeft, right: pb.left + panel.clientLeft + panel.clientWidth };
  const t = h.querySelector('.recipe-section-title');
  const title = t.getBoundingClientRect();
  const tools = [...h.querySelectorAll('.ing-tools > *, .weights-control > *')].filter((n) => n.offsetParent).map((n) => n.getBoundingClientRect());
  const all = [title, ...tools];
  return {
    overflow: t.scrollWidth > t.clientWidth || all.some((b) => b.right > inner.right + 0.5 || b.left < inner.left - 0.5) || tools.some((b) => b.left < title.right + 4),
    oneLine: tools.every((b) => b.top < title.bottom && b.bottom > title.top),
    titleLines: Math.round(title.height / parseFloat(getComputedStyle(t).lineHeight)),
    gap: Math.round(Math.min(...tools.map((b) => b.left)) - title.right),
  };
});

test('the heading row fits on one line in a 260px column and on a 360px phone, in every state', async () => {
  for (const viewport of [{ width: 900, height: 800 }, { width: 360, height: 740 }]) {
    await withPage({ hash: '#/', viewport }, async ({ page, stub }) => {
      addAll(stub);
      await open(page, EGGS_ID, 'Eggs');
      const plainHeight = await page.locator('.recipe-panel > .ing-head').evaluate((h) => h.getBoundingClientRect().height);
      await open(page, CAKE_ID, 'Cake');
      const head = page.locator('.recipe-panel > .ing-head');
      if (viewport.width === 900) assert.ok((await page.locator('.recipe-aside').boundingBox()).width <= 270, 'the narrowest column');
      assert.equal(await head.evaluate((h) => h.getBoundingClientRect().height), plainHeight, 'the toggle adds no height to the heading');
      const check = async (what) => {
        const f = await headFits(page);
        assert.equal(f.overflow, false, `${viewport.width}px, ${what}: nothing overflows (${JSON.stringify(f)})`);
        assert.equal(f.oneLine, true, `${viewport.width}px, ${what}: one line`);
        assert.equal(f.titleLines, 1, `${viewport.width}px, ${what}: the title does not wrap`);
      };
      await check('off');
      const release = stub.holdScale();
      await byWeight(page).click();
      await page.locator('.weights-toggle.is-converting').waitFor();
      await check('converting');
      release();
      await page.locator('.weights-disclaimer').waitFor();
      await check('on');
      // the options button is in the row, left of the toggle and clear of the title
      const [ob, tb, title] = await Promise.all([optionsBtn(page).boundingBox(), byWeight(page).boundingBox(), page.locator('.ing-head .recipe-section-title').boundingBox()]);
      assert.ok(ob.width >= 24 && ob.x + ob.width <= tb.x + 0.5 && ob.x >= title.x + title.width + 4, `${viewport.width}px: the options button fits (${JSON.stringify(ob)})`);
      if (viewport.width === 360) assert.ok(ob.height >= 44, 'the full tap height on a phone');
      // the menu: a dropdown inside the panel in the narrow column, a bottom sheet on the phone
      await optionsBtn(page).click();
      await page.waitForTimeout(400); // the menu's opening animation
      const list = await page.getByRole('menu', { name: 'Weight options' }).boundingBox();
      if (viewport.width === 900) {
        const aside = await page.locator('.recipe-aside').boundingBox();
        assert.ok(list.x >= aside.x - 0.5 && list.x + list.width <= aside.x + aside.width + 0.5, `the dropdown is not cut off by the column (${JSON.stringify(list)})`);
        assert.equal(await smallItem(page).evaluate((n) => n.querySelector('.menu-label').scrollWidth <= n.querySelector('.menu-label').clientWidth), true, 'its names are whole');
      } else {
        assert.ok(list.x === 0 && list.width === 360 && Math.round(list.y + list.height) === 740, `a bottom sheet (${JSON.stringify(list)})`);
      }
      await page.keyboard.press('Escape');
      if (viewport.width === 360) {
        await page.getByRole('button', { name: 'Hide ingredients' }).click();
        await check('on, list hidden');
        // the toggle stays in the heading row with the list hidden: it changes the method too
        assert.equal(await byWeight(page).isVisible(), true);
        assert.equal(await optionsBtn(page).isVisible(), true, 'the options with it');
        assert.equal(await page.locator('.tick-line').isVisible(), false);
      }
    });
  }
});
