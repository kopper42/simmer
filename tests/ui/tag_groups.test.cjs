'use strict';
// Home with tag groups defined (views/home.js, docs/TAXONOMY.md "Tag groups"): the filter row is a
// Category menu and one menu per group; one choice per menu, the choices combine; counts come from
// GET /api/facets. Without groups the pill row of home.test.cjs stays.
//
// The collection (the stub's `pictures` set, nine recipes):
//   Bread [baking]                         Garlic Pasta [quick, vegetarian] Dinner
//   Old Soup []                            Pancakes [breakfast, sweet] Breakfast
//   Green Salad [quick, vegetarian] Lunch  Tomato Soup [vegetarian] Dinner
//   Lemon Rice [side] Dinner               Shakshuka [breakfast] Breakfast
//   Winter Stew [slow] Dinner
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
after(closeBrowser);

const GROUPS = [
  { name: 'Diet', tags: ['vegetarian', 'vegan'] }, // vegan: used by no recipe
  { name: 'Meal', tags: ['breakfast', 'side', 'sweet'] },
  { name: 'Speed', tags: ['quick', 'slow'] },
  { name: 'Unused', tags: ['nothing-here'] }, // no tag of it is used: no menu
  { name: 'Empty', tags: [] },
];
// the `pictures` set has one recipe whose picture is missing on purpose: its 404 is expected
const PIC_404 = ['404'];
const grouped = (extra = {}) => ({ stub: { pictures: true, tagGroups: GROUPS }, ...extra, allowHttp: [...PIC_404, ...(extra.allowHttp || [])] });

const nav = (page) => page.getByRole('navigation', { name: 'Filter recipes' });
const menuButton = (page, name) => nav(page).getByRole('button', { name, exact: true });
const option = (page, name) => page.getByRole('menuitemradio', { name: new RegExp('^' + name + '\\b') });
const cardCount = (page, n) => page.waitForFunction((n) => document.querySelectorAll('.recipe-card').length === n, n);
const titles = (page) => page.locator('.recipe-card h2').allTextContents();
const hash = (page) => page.evaluate(() => decodeURIComponent(location.hash));
const hashIs = (page, want) => page.waitForFunction((want) => decodeURIComponent(location.hash) === want, want);
// the list requests of Home, without its one "has the collection any variation?" request
// (variation=true&limit=1, views/home.js paintResults)
const listRequests = (stub) => stub.requests('GET', '/api/recipes').filter((r) => r.path === '/api/recipes' && !(r.query.variation === 'true' && r.query.limit === '1'));
const facetRequests = (stub) => stub.requests('GET', '/api/facets');
/** The query of the newest list request once it satisfies `ok` (the page asks after the hash changes). */
async function lastListQuery(stub, ok) {
  for (let i = 0; i < 100; i++) {
    const q = listRequests(stub).at(-1)?.query;
    if (q && ok(q)) return q;
    await new Promise((r) => setTimeout(r, 20));
  }
  assert.fail('no list request matched: ' + JSON.stringify(listRequests(stub).at(-1)?.query));
}
/** The open menu's box once it has stopped moving (the phone sheet slides up). */
async function menuBox(page) {
  const list = page.locator('[role="menu"]:not([hidden])');
  await list.evaluate((l) => Promise.all(l.getAnimations().map((a) => a.finished)));
  return list.boundingBox();
}
/** The open menu's options as [name, count, disabled, checked]. */
const options = (page) => page.locator('[role="menu"]:not([hidden]) [role="menuitemradio"]').evaluateAll((items) => items.map((i) =>
  [i.querySelector('.menu-label').textContent, i.querySelector('.menu-count')?.textContent ?? null, i.getAttribute('aria-disabled') === 'true', i.getAttribute('aria-checked') === 'true']));
/** Open a menu and wait until its counts are in (they arrive after the row is painted). */
async function open(page, name) {
  await menuButton(page, name).click();
  await page.locator('[role="menu"]:not([hidden]) .menu-count').first().waitFor();
}
const choose = async (page, menu, name) => { await open(page, menu); await option(page, name).click(); };

test('with groups: a Category menu, a divider and one menu per group in file order; no pill row, no hint', () =>
  withPage(grouped(), async ({ page, stub }) => {
    await cardCount(page, 9);
    await menuButton(page, 'Category').waitFor();
    assert.deepEqual(await nav(page).locator('.filter-menu-btn').allInnerTexts(), ['Category', 'Diet', 'Meal', 'Speed'],
      'a group whose tags no recipe uses (Unused) and an empty group get no menu');
    // the divider sits between Category and the groups
    assert.deepEqual(await nav(page).locator('.filter-menu-row > *').evaluateAll((k) => k.map((x) => x.className.split(' ')[0])),
      ['filter-menu', 'filter-sep', 'filter-menu', 'filter-menu', 'filter-menu']);
    assert.equal(await page.locator('.filter-row, .filter-group, .pill-more').count(), 0, 'the pill row is gone');
    assert.equal(await nav(page).getByRole('link').count(), 0, 'nothing is chosen: no remove control, no loose pill');
    assert.equal((await nav(page).innerText()).replace(/\s+/g, ' ').trim(), 'Category Diet Meal Speed', 'no explanatory line under the row');
    for (const name of ['Category', 'Diet', 'Meal', 'Speed']) {
      const b = menuButton(page, name);
      assert.equal(await b.getAttribute('aria-haspopup'), 'menu');
      assert.equal(await b.getAttribute('aria-expanded'), 'false');
    }
    // the counts were asked for once, with the list's filters
    await waitForRequests(stub, 'GET', '/api/facets', 1);
    assert.deepEqual(facetRequests(stub).at(-1).query, {});
    assert.equal(await page.locator('main .result-count').textContent(), '9 recipes');
  }));

test('options show the number of matching recipes, in the group\'s order; a tag no recipe uses is not offered', () =>
  withPage(grouped(), async ({ page }) => {
    await cardCount(page, 9);
    await open(page, 'Meal');
    assert.equal(await menuButton(page, 'Meal').getAttribute('aria-expanded'), 'true');
    assert.deepEqual(await options(page), [['breakfast', '2', false, false], ['side', '1', false, false], ['sweet', '1', false, false]]);
    await page.keyboard.press('Escape');
    await open(page, 'Diet');
    assert.deepEqual(await options(page), [['vegetarian', '3', false, false]], 'vegan is in the group but on no recipe');
    await page.keyboard.press('Escape');
    await open(page, 'Category');
    assert.deepEqual(await options(page), [['Breakfast', '2', false, false], ['Dinner', '4', false, false], ['Lunch', '1', false, false]]);
  }));

test('choosing an option closes the menu, names it on the button, and updates the route and the request', () =>
  withPage(grouped(), async ({ page, stub }) => {
    await cardCount(page, 9);
    await choose(page, 'Diet', 'vegetarian');
    await hashIs(page, '#/?tags=vegetarian');
    await cardCount(page, 3);
    assert.deepEqual(await titles(page), ['Garlic Pasta', 'Green Salad', 'Tomato Soup']);
    assert.equal(await page.locator('[role="menu"]:not([hidden])').count(), 0, 'the menu closed');
    const button = menuButton(page, 'Diet: vegetarian');
    await button.waitFor();
    assert.match(await button.getAttribute('class'), /\bis-active\b/);
    assert.ok(await page.evaluate(() => document.activeElement?.dataset.key === 'menu:group:Diet'), 'focus is back on the menu button');
    assert.ok(await nav(page).getByRole('link', { name: 'Remove Diet filter: vegetarian' }).isVisible());
    const q = listRequests(stub).at(-1).query;
    assert.equal(q.tags, 'vegetarian');
    assert.equal(q.tag, undefined);
    assert.equal(q.limit, '100');
    assert.equal(facetRequests(stub).at(-1).query.tags, 'vegetarian');
    assert.equal(await page.locator('main .result-count').textContent(), '3 recipes tagged vegetarian');
    // Back undoes the choice
    await page.goBack();
    await cardCount(page, 9);
    await menuButton(page, 'Diet').waitFor();
  }));

test('choices combine across menus and with the category and the search', () =>
  withPage(grouped(), async ({ page, stub }) => {
    await cardCount(page, 9);
    await choose(page, 'Diet', 'vegetarian');
    await cardCount(page, 3);
    await choose(page, 'Speed', 'quick');
    await hashIs(page, '#/?tags=vegetarian,quick');
    await cardCount(page, 2);
    assert.deepEqual(await titles(page), ['Garlic Pasta', 'Green Salad']);
    assert.equal(await page.locator('main .result-count').textContent(), '2 recipes tagged vegetarian and quick');
    await choose(page, 'Category', 'Lunch');
    await hashIs(page, '#/?tags=vegetarian,quick&category=Lunch');
    await cardCount(page, 1);
    assert.deepEqual(await titles(page), ['Green Salad']);
    let q = listRequests(stub).at(-1).query;
    assert.deepEqual([q.tags, q.category], ['vegetarian,quick', 'Lunch']);
    assert.equal(await page.locator('main .result-count').textContent(), '1 recipe in Lunch tagged vegetarian and quick');
    assert.deepEqual(await nav(page).locator('.filter-menu-btn').allInnerTexts(), ['Category: Lunch', 'Diet: vegetarian', 'Meal', 'Speed: quick']);
    // the search narrows the same set and keeps the choices
    await page.fill('#q', 'lettuce');
    await hashIs(page, '#/?tags=vegetarian,quick&category=Lunch&q=lettuce');
    // the same one card as before: wait for the searched result itself, not the count
    const searched = '1 recipe in Lunch tagged vegetarian and quick for “lettuce”';
    await page.waitForFunction((t) => document.querySelector('main .result-count')?.textContent === t, searched);
    await cardCount(page, 1);
    q = listRequests(stub).at(-1).query;
    assert.deepEqual([q.q, q.tags, q.category], ['lettuce', 'vegetarian,quick', 'Lunch']);
    assert.deepEqual([facetRequests(stub).at(-1).query.q, facetRequests(stub).at(-1).query.tags], ['lettuce', 'vegetarian,quick']);
    assert.equal(await page.locator('main .result-count').textContent(), searched);
  }));

test('a menu counts without its own choice; an option that would give nothing is disabled, unless it is the chosen one', () =>
  withPage(grouped({ hash: '#/?tags=vegetarian' }), async ({ page }) => {
    await cardCount(page, 3);
    // Diet ignores its own choice; the chosen option is ticked
    await open(page, 'Diet: vegetarian');
    assert.deepEqual(await options(page), [['vegetarian', '3', false, true]]);
    assert.ok(await option(page, 'vegetarian').evaluate((o) => o === document.activeElement), 'the menu opens on the chosen option');
    await page.keyboard.press('Escape');
    // the other menus are narrowed by it
    await open(page, 'Speed');
    assert.deepEqual(await options(page), [['quick', '2', false, false], ['slow', '0', true, false]]);
    // a disabled option cannot be chosen: nothing changes and the menu stays open
    await option(page, 'slow').click({ force: true });
    assert.equal(await hash(page), '#/?tags=vegetarian');
    assert.equal(await menuButton(page, 'Speed').getAttribute('aria-expanded'), 'true');
    await page.keyboard.press('Escape');
    await open(page, 'Category');
    assert.deepEqual(await options(page), [['Breakfast', '0', true, false], ['Dinner', '2', false, false], ['Lunch', '1', false, false]]);
    await page.keyboard.press('Escape');
    // within one menu the user can switch: Speed counts as if no speed were chosen
    await choose(page, 'Speed', 'quick');
    await cardCount(page, 2);
    await open(page, 'Speed: quick');
    assert.deepEqual(await options(page), [['quick', '2', false, true], ['slow', '0', true, false]]);
    await page.keyboard.press('Escape');
    await open(page, 'Meal');
    assert.deepEqual(await options(page), [['breakfast', '0', true, false], ['side', '0', true, false], ['sweet', '0', true, false]]);
  }));

test('switching inside a menu replaces the choice; choosing the active option again clears it', () =>
  withPage(grouped({ hash: '#/?tags=breakfast' }), async ({ page, stub }) => {
    await cardCount(page, 2);
    await choose(page, 'Meal: breakfast', 'side');
    await hashIs(page, '#/?tags=side');
    await cardCount(page, 1);
    assert.deepEqual(await titles(page), ['Lemon Rice']);
    assert.equal(listRequests(stub).at(-1).query.tags, 'side');
    await choose(page, 'Meal: side', 'side');
    await hashIs(page, '#/');
    await cardCount(page, 9);
    await menuButton(page, 'Meal').waitFor();
    const q = listRequests(stub).at(-1).query;
    assert.equal(q.tags, undefined);
    assert.equal(q.tag, undefined);
  }));

test('the remove control clears one menu and leaves the others; focus moves to that menu\'s button', () =>
  withPage(grouped({ hash: '#/?tags=vegetarian,quick&category=Dinner' }), async ({ page, stub }) => {
    await cardCount(page, 1);
    assert.deepEqual(await titles(page), ['Garlic Pasta']);
    const remove = nav(page).getByRole('link', { name: 'Remove Diet filter: vegetarian' });
    await remove.focus();
    await page.keyboard.press('Enter');
    await hashIs(page, '#/?category=Dinner&tags=quick');
    await cardCount(page, 1);
    await lastListQuery(stub, (q) => q.tags === 'quick');
    assert.deepEqual(await nav(page).locator('.filter-menu-btn').allInnerTexts(), ['Category: Dinner', 'Diet', 'Meal', 'Speed: quick']);
    assert.ok(await page.evaluate(() => document.activeElement?.dataset.key === 'menu:group:Diet'), 'focus moved to the Diet button');
    await nav(page).getByRole('link', { name: 'Remove Category filter: Dinner' }).click();
    await hashIs(page, '#/?tags=quick');
    await cardCount(page, 2);
    await nav(page).getByRole('link', { name: 'Remove Speed filter: quick' }).click();
    await hashIs(page, '#/');
    await cardCount(page, 9);
    assert.equal(await nav(page).getByRole('link').count(), 0);
  }));

test('a tag in the URL that is in no group shows as a removable pill, and combines with the menus', () =>
  withPage(grouped({ hash: '#/?tags=baking' }), async ({ page, stub }) => {
    await cardCount(page, 1);
    assert.deepEqual(await titles(page), ['Bread']);
    const loose = nav(page).getByRole('link', { name: 'baking, active filter, remove' });
    await loose.waitFor();
    assert.equal(await loose.getAttribute('aria-current'), 'true');
    assert.deepEqual(await nav(page).locator('.filter-menu-btn').allInnerTexts(), ['Category', 'Diet', 'Meal', 'Speed'], 'no menu claims it');
    assert.equal(await page.locator('main .result-count').textContent(), '1 recipe tagged baking');
    // it narrows the menus' counts like any other filter
    await open(page, 'Speed');
    assert.deepEqual(await options(page), [['quick', '0', true, false], ['slow', '0', true, false]]);
    await page.keyboard.press('Escape');
    await loose.click();
    await hashIs(page, '#/');
    await cardCount(page, 9);
    assert.equal(listRequests(stub).at(-1).query.tags, undefined);
  }));

test('several tags that match nothing together: the empty state names them and "Clear filters" clears all', () =>
  withPage(grouped({ hash: '#/?tags=baking,vegetarian&category=Dinner' }), async ({ page }) => {
    await page.getByRole('heading', { name: 'No recipes with these filters' }).waitFor();
    assert.match(await page.locator('.empty-state').textContent(), /No recipe has the category “Dinner”, tag “baking” and tag “vegetarian” together\. Remove one of them\./);
    assert.equal(await page.locator('main .result-count').textContent(), 'No recipes found.');
    // the row still offers every way out
    await menuButton(page, 'Diet: vegetarian').waitFor();
    await nav(page).getByRole('link', { name: 'baking, active filter, remove' }).waitFor();
    await page.getByRole('link', { name: 'Clear filters' }).click();
    await hashIs(page, '#/');
    await cardCount(page, 9);
  }));

test('several tags with a search that matches nothing: the message offers to remove one of the filters', () =>
  withPage(grouped({ hash: '#/?q=zzz&tags=quick,vegetarian' }), async ({ page }) => {
    await page.getByRole('heading', { name: 'No recipes match “zzz”' }).waitFor();
    assert.match(await page.locator('.empty-state').textContent(), /or remove one of the filters \(tag “quick” and tag “vegetarian”\)\./);
    await page.getByRole('link', { name: 'Clear filters' }).click();
    await hashIs(page, '#/?q=zzz');
  }));

test('an old tag=x link still works: its menu shows the choice, and the next choice writes the tags list', () =>
  withPage(grouped({ hash: '#/?tag=quick' }), async ({ page, stub }) => {
    await cardCount(page, 2);
    assert.equal(listRequests(stub).at(-1).query.tag, 'quick');
    await menuButton(page, 'Speed: quick').waitFor();
    assert.equal(await page.locator('main .result-count').textContent(), '2 recipes tagged quick');
    await open(page, 'Diet');
    assert.deepEqual(await options(page), [['vegetarian', '2', false, false]], 'the facet request carried the old tag');
    await option(page, 'vegetarian').click();
    await hashIs(page, '#/?tags=quick,vegetarian');
    const q = await lastListQuery(stub, (q) => q.tags != null);
    assert.deepEqual([q.tag, q.tags], [undefined, 'quick,vegetarian']);
    await cardCount(page, 2);
  }));

test('a category in the URL that no recipe has still shows on its menu and can be removed', () =>
  withPage(grouped({ hash: '#/?category=Gone' }), async ({ page }) => {
    await page.getByRole('heading', { name: 'No recipes with these filters' }).waitFor();
    await menuButton(page, 'Category: Gone').waitFor();
    await nav(page).getByRole('link', { name: 'Remove Category filter: Gone' }).click();
    await cardCount(page, 9);
  }));

test('keyboard: arrows open and move, Enter chooses, Escape closes and returns focus, Tab and an outside click close', () =>
  withPage(grouped(), async ({ page }) => {
    await cardCount(page, 9);
    const meal = menuButton(page, 'Meal');
    await meal.focus();
    await page.keyboard.press('ArrowDown');
    await page.locator('[role="menu"]:not([hidden])').waitFor();
    assert.equal(await meal.getAttribute('aria-expanded'), 'true');
    const focused = () => page.evaluate(() => document.activeElement?.querySelector('.menu-label')?.textContent ?? null);
    assert.equal(await focused(), 'breakfast');
    await page.keyboard.press('ArrowDown');
    assert.equal(await focused(), 'side');
    await page.keyboard.press('End');
    assert.equal(await focused(), 'sweet');
    await page.keyboard.press('ArrowDown');
    assert.equal(await focused(), 'breakfast', 'the arrows wrap');
    // Escape: closed, nothing chosen, focus back on the button
    await page.keyboard.press('Escape');
    assert.equal(await meal.getAttribute('aria-expanded'), 'false');
    assert.equal(await page.locator('[role="menu"]:not([hidden])').count(), 0);
    assert.ok(await meal.evaluate((b) => b === document.activeElement));
    assert.equal(await hash(page), '');
    // Enter opens (it is a button), the first letter moves, Enter chooses
    await page.keyboard.press('Enter');
    await page.locator('[role="menu"]:not([hidden])').waitFor();
    await page.keyboard.press('s');
    assert.equal(await focused(), 'side');
    await page.keyboard.press('Enter');
    await hashIs(page, '#/?tags=side');
    await cardCount(page, 1);
    assert.ok(await page.evaluate(() => document.activeElement?.dataset.key === 'menu:group:Meal'), 'focus returns to the menu button');
    // an outside click closes without choosing (the layout toggle is clear of the open list)
    await menuButton(page, 'Speed').click();
    await page.locator('[role="menu"]:not([hidden])').waitFor();
    await page.getByRole('button', { name: 'Cards' }).click();
    assert.equal(await page.locator('[role="menu"]:not([hidden])').count(), 0);
    assert.equal(await menuButton(page, 'Speed').getAttribute('aria-expanded'), 'false');
    assert.equal(await hash(page), '#/?tags=side');
    // Tab leaves the menu and closes it
    await menuButton(page, 'Speed').focus();
    await page.keyboard.press('ArrowUp');
    assert.equal(await focused(), 'slow', 'ArrowUp opens on the last option');
    await page.keyboard.press('Tab');
    assert.equal(await page.locator('[role="menu"]:not([hidden])').count(), 0);
  }));

test('options are radio items with a checked state and a name that includes the count', () =>
  withPage(grouped({ hash: '#/?tags=quick' }), async ({ page }) => {
    await cardCount(page, 2);
    await open(page, 'Speed: quick');
    const list = page.getByRole('menu', { name: 'Speed' });
    await list.waitFor();
    assert.equal(await list.getByRole('menuitemradio').count(), 2);
    assert.equal(await list.getByRole('menuitemradio', { name: 'quick 2', checked: true }).count(), 1);
    assert.equal(await list.getByRole('menuitemradio', { name: 'slow 1', checked: false }).count(), 1);
    assert.equal(await menuButton(page, 'Speed: quick').getAttribute('aria-controls'), await list.getAttribute('id'));
  }));

for (const [width, height] of [[360, 740], [412, 915]]) {
  test(`phone ${width}px: the row wraps inside the page and an open menu stays inside the viewport`, () =>
    withPage(grouped({ viewport: { width, height }, hash: '#/?tags=vegetarian,quick&category=Dinner' }), async ({ page }) => {
      await cardCount(page, 1);
      // waited for, not measured once: the row may still be laying out when the card is there
      const inside = await page.waitForFunction((sel) => [...document.querySelectorAll(sel)].map((e) => e.getBoundingClientRect())
        .every((r) => r.left >= 0 && r.right <= window.innerWidth && r.width > 0), '.filter-menu-btn, .filter-menu-remove', { timeout: 3000 })
        .then(() => true, () => false);
      assert.ok(inside, 'every control of the row is inside the viewport');
      assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), 'the page does not scroll sideways');
      const tops = await page.locator('.filter-menu').evaluateAll((els) => new Set(els.map((e) => Math.round(e.getBoundingClientRect().top))).size);
      assert.ok(tops > 1, 'the row wrapped onto more than one line');
      for (const name of ['Category: Dinner', 'Meal', 'Speed: quick']) {
        await open(page, name);
        const box = await menuBox(page);
        assert.ok(box.x >= 0 && box.x + box.width <= width + 0.5, `${name}: ${JSON.stringify(box)} is inside ${width}px`);
        assert.ok(box.y >= 0 && box.y + box.height <= height + 0.5, `${name}: ${JSON.stringify(box)} is inside ${height}px`);
        assert.ok(await option(page, name === 'Meal' ? 'side' : name.split(': ')[1]).isVisible());
        await page.keyboard.press('Escape');
        assert.equal(await page.locator('[role="menu"]:not([hidden])').count(), 0);
      }
    }));
}

test('a narrow window above the phone layout: a menu near the right edge opens leftwards and stays inside', () =>
  withPage(grouped({ viewport: { width: 640, height: 800 }, hash: '#/?tags=vegetarian,breakfast,quick&category=Dinner' }), async ({ page }) => {
    await page.getByRole('heading', { name: 'No recipes with these filters' }).waitFor();
    for (const b of await nav(page).locator('.filter-menu-btn').all()) {
      await b.click();
      const box = await menuBox(page);
      assert.ok(box.x >= 0 && box.x + box.width <= 640, `${await b.innerText()}: ${JSON.stringify(box)} is inside 640px`);
      await page.keyboard.press('Escape');
    }
  }));

test('the menus still work when the counts cannot be loaded: no counts, nothing disabled', () =>
  withPage(grouped({ allowHttp: [503] }), async ({ page, stub }) => {
    await cardCount(page, 9);
    // the first counts may already be in: fail every later request, then change the filters, so
    // the counts for what is on screen are certain to be missing
    stub.override('GET', '/api/facets', 503, { error: { code: 'unavailable', message: 'down' } }, 99);
    await page.evaluate(() => { location.hash = '#/?category=Dinner'; });
    await cardCount(page, 4);
    await menuButton(page, 'Diet').click();
    assert.deepEqual(await options(page), [['vegetarian', null, false, false]]);
    await option(page, 'vegetarian').click();
    await cardCount(page, 2);
    assert.match(await hash(page), /tags=vegetarian/);
  }));

test('recipe cards keep showing all of a recipe\'s tags, grouped or not', () =>
  withPage(grouped(), async ({ page }) => {
    await cardCount(page, 9);
    const pasta = page.locator('.recipe-card', { hasText: 'Garlic Pasta' });
    assert.equal(await pasta.locator('.tag.tag-cat').textContent(), 'Dinner');
    assert.deepEqual(await pasta.locator('.tag:not(.tag-cat)').allTextContents(), ['quick', 'vegetarian']);
    assert.deepEqual(await page.locator('.recipe-card', { hasText: 'Bread' }).locator('.tag:not(.tag-cat)').allTextContents(), ['baking']);
  }));

// ---- no groups: the pill row, unchanged (home.test.cjs holds its tests) ---------------------------

for (const [what, stubOpts] of [['a server that knows no groups', { pictures: true }], ['an empty group list', { pictures: true, tagGroups: [] }]]) {
  test(`without groups (${what}): the pill row with All, categories and tags, and no facet request`, () =>
    withPage({ stub: stubOpts, allowHttp: PIC_404 }, async ({ page, stub }) => {
      await cardCount(page, 9);
      await nav(page).getByRole('link', { name: 'All' }).waitFor();
      assert.equal(await page.locator('.filter-menu, .filter-menu-btn, main [role="menu"]').count(), 0);
      assert.deepEqual((await page.getByRole('group', { name: 'Categories' }).locator('.pill').allInnerTexts()).map((t) => t.replace(/\s+/g, ' ')), ['Breakfast 2', 'Dinner 4', 'Lunch 1']);
      assert.deepEqual((await page.getByRole('group', { name: 'Tags' }).getByRole('link').allInnerTexts()).map((t) => t.replace(/\s+/g, ' ')),
        ['baking 1', 'breakfast 2', 'quick 2', 'side 1', 'slow 1', 'sweet 1', 'vegetarian 3']);
      // one tag at a time, written as `tag`
      await page.getByRole('group', { name: 'Tags' }).getByRole('link', { name: /^quick/ }).click();
      await hashIs(page, '#/?tag=quick');
      await cardCount(page, 2);
      await page.getByRole('group', { name: 'Tags' }).getByRole('link', { name: /^vegetarian/ }).click();
      await hashIs(page, '#/?tag=vegetarian');
      await cardCount(page, 3);
      const q = listRequests(stub).at(-1).query;
      assert.deepEqual([q.tag, q.tags], ['vegetarian', undefined]);
      assert.equal(facetRequests(stub).length, 0, 'the counts are only asked for when there are menus');
    }));
}

test('without groups, a link with several tags filters by all of them and each can be removed', () =>
  withPage({ stub: { pictures: true }, allowHttp: PIC_404, hash: '#/?tags=quick,vegetarian' }, async ({ page, stub }) => {
    await cardCount(page, 2);
    assert.equal(listRequests(stub).at(-1).query.tags, 'quick,vegetarian');
    assert.equal(await page.locator('main .result-count').textContent(), '2 recipes tagged quick and vegetarian');
    assert.equal(await page.getByRole('group', { name: 'Tags' }).locator('.pill[aria-current="true"]').count(), 2);
    await page.getByRole('link', { name: 'quick (2), active filter, remove' }).click();
    await hashIs(page, '#/?tag=vegetarian');
    await cardCount(page, 3);
  }));
