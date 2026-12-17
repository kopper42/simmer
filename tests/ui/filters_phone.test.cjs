'use strict';
// Home with tag groups on a phone (views/home.js paintPhone, views/home-filters.js): under 600px
// the row of menus is one line, a "Filters" button and a removable chip per chosen filter. The
// button opens a bottom sheet with a section per menu; choices there are staged (counts and "Show
// N recipes" from GET /api/facets) and applied with one navigation. From 600px the row of menus of
// tag_groups.test.cjs is back.
//
// The collection (the stub's `pictures` set, nine recipes), as in tag_groups.test.cjs:
//   Bread [baking]                         Garlic Pasta [quick, vegetarian] Dinner
//   Old Soup []                            Pancakes [breakfast, sweet] Breakfast
//   Green Salad [quick, vegetarian] Lunch  Tomato Soup [vegetarian] Dinner
//   Lemon Rice [side] Dinner               Shakshuka [breakfast] Breakfast
//   Winter Stew [slow] Dinner
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { detailFromSource } = require('./lib/stub-server.cjs');
after(closeBrowser);

const GROUPS = [
  { name: 'Diet', tags: ['vegetarian', 'vegan'] }, // vegan: used by no recipe
  { name: 'Meal', tags: ['breakfast', 'side', 'sweet'] },
  { name: 'Speed', tags: ['quick', 'slow'] },
  { name: 'Unused', tags: ['nothing-here'] }, // no tag of it is used: no section
  { name: 'Empty', tags: [] },
];
const PHONE = { width: 360, height: 740 };
// the `pictures` set has one recipe whose picture is missing on purpose: its 404 is expected
const phone = (extra = {}) => ({ stub: { pictures: true, tagGroups: GROUPS }, viewport: PHONE, ...extra, allowHttp: ['404', ...(extra.allowHttp || [])] });

const nav = (page) => page.getByRole('navigation', { name: 'Filter recipes' });
const filtersButton = (page) => nav(page).locator('[data-key="filters"]');
const sheet = (page) => page.getByRole('dialog', { name: 'Filters' });
const section = (page, name) => sheet(page).getByRole('group', { name, exact: true });
const chip = (page, sec, name) => section(page, sec).getByRole('button', { name: new RegExp('^' + name + '\\b') });
const showButton = (page) => sheet(page).locator('.filter-sheet-show');
const cardCount = (page, n) => page.waitForFunction((n) => document.querySelectorAll('.recipe-card').length === n, n);
const hash = (page) => page.evaluate(() => decodeURIComponent(location.hash));
const hashIs = (page, want) => page.waitForFunction((want) => decodeURIComponent(location.hash) === want, want);
const listRequests = (stub) => stub.requests('GET', '/api/recipes').filter((r) => r.path === '/api/recipes' && !(r.query.variation === 'true' && r.query.limit === '1'));
const facetRequests = (stub) => stub.requests('GET', '/api/facets');
/** The chips of the row: their accessible names. */
const chips = (page) => nav(page).getByRole('link').evaluateAll((ls) => ls.map((l) => l.getAttribute('aria-label')));

/** The sheet's sections as [heading, [[name, count, pressed, disabled], ...]] (Variations: [heading, checked radio]). */
const sections = (page) => page.locator('.filter-sheet .filter-sheet-section').evaluateAll((secs) => secs.map((s) => {
  const heading = s.querySelector('h3').textContent;
  const radio = s.querySelector('[role="radio"][aria-checked="true"]');
  if (radio) return [heading, radio.textContent];
  return [heading, [...s.querySelectorAll('.pill')].map((p) => [p.querySelector('span').textContent, p.querySelector('.count')?.textContent ?? null,
    p.getAttribute('aria-pressed') === 'true', p.getAttribute('aria-disabled') === 'true'])];
}));
/** Open the sheet and wait until it has stopped moving (and, unless `counts: false`, its counts are in). */
async function openSheet(page, { counts = true } = {}) {
  await filtersButton(page).click();
  await sheet(page).waitFor();
  await sheet(page).evaluate((d) => Promise.all(d.getAnimations().map((a) => a.finished)));
  if (counts) await sheet(page).locator('.filter-sheet-options .count').first().waitFor();
}
/** Wait until the Show button reads `label`. */
const showReads = (page, label) => page.waitForFunction((l) => document.querySelector('.filter-sheet-show')?.textContent === l, label);

const SECTIONS = [
  ['Category', [['Breakfast', '2', false, false], ['Dinner', '4', false, false], ['Lunch', '1', false, false]]],
  ['Diet', [['vegetarian', '3', false, false]]],
  ['Meal', [['breakfast', '2', false, false], ['side', '1', false, false], ['sweet', '1', false, false]]],
  ['Speed', [['quick', '2', false, false], ['slow', '1', false, false]]],
  ['Other tags', [['baking', '1', false, false]]],
];

test('phone: nothing chosen, the row is one line with only "Filters", one tap target high', () =>
  withPage(phone(), async ({ page }) => {
    await cardCount(page, 9);
    await filtersButton(page).waitFor();
    assert.equal(await nav(page).getByRole('button').count(), 1);
    assert.equal(await nav(page).getByRole('button', { name: 'Filters', exact: true }).count(), 1, 'the name is just "Filters"');
    assert.equal(await filtersButton(page).getAttribute('aria-haspopup'), 'dialog');
    assert.equal(await nav(page).getByRole('link').count(), 0, 'no chips');
    assert.equal(await page.locator('main :is(.filter-menu-btn, .vswitch, [role="menu"])').count(), 0, 'no menus in the page');
    assert.equal((await nav(page).innerText()).trim(), 'Filters');
    const m = await page.evaluate(() => {
      const b = document.querySelector('[data-key="filters"]').getBoundingClientRect();
      const n = document.querySelector('nav[aria-label="Filter recipes"]').getBoundingClientRect();
      return { button: b.height, nav: n.height, card: document.querySelector('.recipe-card').getBoundingClientRect().top };
    });
    assert.ok(m.button >= 44, `the button is a tap target (${m.button})`);
    assert.ok(m.nav < 2 * 44, `one line (${m.nav}px)`);
    assert.ok(m.card < 260, `the first recipe starts high up (${m.card}px)`);
  }));

test('phone: the sheet has a section per menu in the row\'s order, with names and counts; focus starts on the first option', () =>
  withPage(phone(), async ({ page, stub }) => {
    await cardCount(page, 9);
    await waitForRequests(stub, 'GET', '/api/facets', 1);
    await openSheet(page);
    assert.deepEqual(await sections(page), SECTIONS, 'a group with no used tag (Unused, Empty) has no section; no variations: no Variations section');
    for (const [name] of SECTIONS) assert.equal(await sheet(page).getByRole('heading', { name, exact: true, level: 3 }).count(), 1);
    assert.equal(await page.evaluate(() => document.activeElement?.textContent), 'Breakfast2');
    assert.equal(await chip(page, 'Category', 'Breakfast').getAttribute('aria-pressed'), 'false');
    assert.equal(await showButton(page).textContent(), 'Show 9 recipes');
    assert.equal(await sheet(page).getByRole('button', { name: 'Clear all' }).isDisabled(), true, 'nothing staged');
    // the sheet is inside the viewport, and its body scrolls inside it
    const box = await sheet(page).boundingBox();
    assert.ok(box.x >= 0 && box.x + box.width <= PHONE.width + 0.5 && box.y >= 0 && box.y + box.height <= PHONE.height + 0.5, JSON.stringify(box));
  }));

test('phone: staged choices change the counts and the Show label through /api/facets; no list request or route change until Show', () =>
  withPage(phone(), async ({ page, stub }) => {
    await cardCount(page, 9);
    await openSheet(page);
    const lists = listRequests(stub).length;
    const facets = facetRequests(stub).length;
    await chip(page, 'Diet', 'vegetarian').click();
    await showReads(page, 'Show 3 recipes');
    assert.equal(facetRequests(stub).length, facets + 1);
    assert.equal(facetRequests(stub).at(-1).query.tags, 'vegetarian');
    assert.equal(await chip(page, 'Diet', 'vegetarian').getAttribute('aria-pressed'), 'true');
    assert.deepEqual((await sections(page)).find(([h]) => h === 'Speed'), ['Speed', [['quick', '2', false, false], ['slow', '0', false, true]]]);
    assert.deepEqual((await sections(page)).find(([h]) => h === 'Category'), ['Category', [['Breakfast', '0', false, true], ['Dinner', '2', false, false], ['Lunch', '1', false, false]]]);
    assert.ok(await chip(page, 'Diet', 'vegetarian').evaluate((c) => c === document.activeElement), 'focus stays on the chosen chip');
    // a 0-count option cannot be chosen
    await chip(page, 'Speed', 'slow').click({ force: true });
    assert.equal(await chip(page, 'Speed', 'slow').getAttribute('aria-pressed'), 'false');
    // the chosen option again clears it; another option of a section replaces its choice
    await chip(page, 'Speed', 'quick').click();
    await showReads(page, 'Show 2 recipes');
    assert.equal(facetRequests(stub).at(-1).query.tags, 'vegetarian,quick');
    await chip(page, 'Diet', 'vegetarian').click();
    await showReads(page, 'Show 2 recipes');
    assert.equal(facetRequests(stub).at(-1).query.tags, 'quick');
    assert.equal(await chip(page, 'Diet', 'vegetarian').getAttribute('aria-pressed'), 'false');
    await chip(page, 'Speed', 'quick').click();
    await showReads(page, 'Show 9 recipes');
    await chip(page, 'Meal', 'breakfast').click();
    await showReads(page, 'Show 2 recipes');
    await chip(page, 'Meal', 'side').click();
    await showReads(page, 'Show 1 recipe');
    assert.equal(await chip(page, 'Meal', 'breakfast').getAttribute('aria-pressed'), 'false', 'side replaced breakfast');
    assert.equal(facetRequests(stub).at(-1).query.tags, 'side');
    await chip(page, 'Category', 'Dinner').click();
    await showReads(page, 'Show 1 recipe');
    assert.deepEqual([facetRequests(stub).at(-1).query.tags, facetRequests(stub).at(-1).query.category], ['side', 'Dinner']);
    // nothing has been applied yet
    assert.equal(listRequests(stub).length, lists, 'no list request while choosing');
    assert.equal(await hash(page), '');
    // Show: one navigation, the sheet closes, the list and the row follow
    await showButton(page).click();
    await hashIs(page, '#/?category=Dinner&tags=side');
    await cardCount(page, 1);
    assert.equal(await sheet(page).count(), 0, 'the sheet closed');
    assert.equal(listRequests(stub).length, lists + 1, 'one list request');
    assert.deepEqual([listRequests(stub).at(-1).query.tags, listRequests(stub).at(-1).query.category], ['side', 'Dinner']);
    assert.equal(await page.locator('.recipe-card h2').textContent(), 'Lemon Rice');
    await nav(page).getByRole('button', { name: 'Filters, 2 chosen' }).waitFor();
    assert.deepEqual(await chips(page), ['Dinner, active filter, remove', 'side, active filter, remove']);
    await page.waitForFunction(() => document.activeElement?.dataset.key === 'filters');
  }));

test('phone: Escape, the close button and the backdrop discard the staged choices; focus returns to Filters', () =>
  withPage(phone({ hash: '#/?tags=vegetarian' }), async ({ page, stub }) => {
    await cardCount(page, 3);
    for (const how of ['Escape', 'close', 'backdrop']) {
      await openSheet(page);
      const lists = listRequests(stub).length;
      assert.equal(await chip(page, 'Diet', 'vegetarian').getAttribute('aria-pressed'), 'true', 'the route\'s choice is pre-chosen');
      await chip(page, 'Speed', 'quick').click();
      await showReads(page, 'Show 2 recipes');
      if (how === 'Escape') await page.keyboard.press('Escape');
      else if (how === 'close') await sheet(page).getByRole('button', { name: 'Close' }).click();
      else await page.mouse.click(10, 10);
      await sheet(page).waitFor({ state: 'detached' });
      assert.equal(await hash(page), '#/?tags=vegetarian', how);
      assert.equal(listRequests(stub).length, lists, how);
      await page.waitForFunction(() => document.activeElement?.dataset.key === 'filters');
    }
    await openSheet(page);
    assert.equal(await chip(page, 'Speed', 'quick').getAttribute('aria-pressed'), 'false', 'nothing was kept');
  }));

test('phone: a filtered link shows its chips and the count on Filters; the sheet starts from it; Clear all', () =>
  withPage(phone({ hash: '#/?tags=vegetarian,quick&category=Dinner' }), async ({ page, stub }) => {
    await cardCount(page, 1);
    await nav(page).getByRole('button', { name: 'Filters, 3 chosen' }).waitFor();
    assert.equal(await filtersButton(page).innerText(), 'Filters\n3');
    assert.deepEqual(await chips(page), ['Dinner, active filter, remove', 'vegetarian, active filter, remove', 'quick, active filter, remove']);
    await openSheet(page);
    const got = await sections(page);
    assert.deepEqual(got.map(([h, o]) => [h, o.filter((x) => x[2]).map((x) => x[0])]),
      [['Category', ['Dinner']], ['Diet', ['vegetarian']], ['Meal', []], ['Speed', ['quick']], ['Other tags', []]]);
    assert.equal(await showButton(page).textContent(), 'Show 1 recipe');
    const lists = listRequests(stub).length;
    const clear = sheet(page).getByRole('button', { name: 'Clear all' });
    await clear.click();
    await showReads(page, 'Show 9 recipes');
    assert.equal(await clear.isDisabled(), true);
    assert.deepEqual((await sections(page)).flatMap(([, o]) => o.filter((x) => x[2])), [], 'nothing chosen');
    assert.equal(listRequests(stub).length, lists);
    await showButton(page).click();
    await hashIs(page, '#/');
    await cardCount(page, 9);
    await nav(page).getByRole('button', { name: 'Filters', exact: true }).waitFor();
    assert.equal(await nav(page).getByRole('link').count(), 0);
  }));

test('phone: removing a chip updates the route and the list; focus goes to Filters', () =>
  withPage(phone({ hash: '#/?tags=vegetarian,quick&category=Dinner' }), async ({ page, stub }) => {
    await cardCount(page, 1);
    const veg = nav(page).getByRole('link', { name: 'vegetarian, active filter, remove' });
    await veg.focus();
    await page.keyboard.press('Enter');
    await hashIs(page, '#/?category=Dinner&tags=quick');
    await waitForRequests(stub, 'GET', '/api/recipes', 2);
    await cardCount(page, 1);
    await page.waitForFunction(() => document.querySelector('main .result-count')?.textContent === '1 recipe in Dinner tagged quick');
    assert.equal(listRequests(stub).at(-1).query.tags, 'quick');
    assert.deepEqual(await chips(page), ['Dinner, active filter, remove', 'quick, active filter, remove']);
    await nav(page).getByRole('button', { name: 'Filters, 2 chosen' }).waitFor();
    assert.ok(await page.evaluate(() => document.activeElement?.dataset.key === 'filters'), 'focus is on Filters');
    await nav(page).getByRole('link', { name: 'Dinner, active filter, remove' }).click();
    await hashIs(page, '#/?tags=quick');
    await cardCount(page, 2);
  }));

test('phone: pressing Show with the route\'s own filters only closes the sheet', () =>
  withPage(phone({ hash: '#/?tag=quick' }), async ({ page, stub }) => {
    await cardCount(page, 2);
    await openSheet(page);
    const lists = listRequests(stub).length;
    assert.equal(await chip(page, 'Speed', 'quick').getAttribute('aria-pressed'), 'true', 'an old tag=x link is chosen too');
    await showButton(page).click();
    await sheet(page).waitFor({ state: 'detached' });
    assert.equal(await hash(page), '#/?tag=quick');
    assert.equal(listRequests(stub).length, lists);
    // a change writes the tags list
    await openSheet(page);
    await chip(page, 'Diet', 'vegetarian').click();
    await showReads(page, 'Show 2 recipes');
    await showButton(page).click();
    await hashIs(page, '#/?tags=quick,vegetarian');
    await cardCount(page, 2);
  }));

test('phone: a chosen option nothing uses still shows first, is not disabled, and the total of 0 disables Show', () =>
  withPage(phone({ hash: '#/?tags=gone' }), async ({ page }) => {
    await page.getByRole('heading', { name: 'No recipes with these filters' }).waitFor();
    await openSheet(page);
    assert.deepEqual((await sections(page)).find(([h]) => h === 'Other tags'), ['Other tags', [['gone', '0', true, false], ['baking', '1', false, false]]]);
    assert.equal(await showButton(page).textContent(), 'No recipes match');
    assert.equal(await showButton(page).isDisabled(), true);
    await chip(page, 'Other tags', 'gone').click();
    await showReads(page, 'Show 9 recipes');
    await showButton(page).click();
    await hashIs(page, '#/');
    await cardCount(page, 9);
  }));

const BREAD = '0e2a9b71-8c6d-5cd5-9b75-116c4a2a1fe8';
test('phone: the Variations choice is the sheet\'s last section, a chip in the row and one on the count', () =>
  withPage(phone(), async ({ page, stub }) => {
    stub.addRecipe(detailFromSource({ id: 'aa000000-0000-4000-8000-000000000001', path: 'seeded-bread.cook', slug: 'seeded-bread' },
      `---\ntitle: Seeded bread\ntags: [baking]\nadapted_from: ${BREAD}\n---\nMix @flour{500%g} with @seeds{50%g}.\n`));
    await page.reload();
    await cardCount(page, 10);
    assert.equal(await nav(page).getByRole('radiogroup').count(), 0, 'no switch in the row');
    await openSheet(page);
    assert.deepEqual((await sections(page)).map(([h]) => h), ['Category', 'Diet', 'Meal', 'Speed', 'Other tags', 'Variations']);
    const sw = sheet(page).getByRole('radiogroup', { name: 'Variations' });
    assert.equal(await sw.getByRole('radio', { name: 'All', checked: true }).count(), 1);
    const facets = facetRequests(stub).length;
    await sw.getByRole('radio', { name: 'Only' }).click();
    await showReads(page, 'Show 1 recipe');
    assert.equal(facetRequests(stub).at(-1).query.variation, 'true');
    assert.equal(facetRequests(stub).length, facets + 1);
    assert.deepEqual((await sections(page)).find(([h]) => h === 'Other tags'), ['Other tags', [['baking', '1', false, false]]]);
    await sw.getByRole('radio', { name: 'Hide' }).click();
    await showReads(page, 'Show 9 recipes');
    await showButton(page).click();
    await hashIs(page, '#/?variation=false');
    await cardCount(page, 9);
    await nav(page).getByRole('button', { name: 'Filters, 1 chosen' }).waitFor();
    assert.deepEqual(await chips(page), ['Variations hidden, active filter, remove']);
    await openSheet(page);
    assert.deepEqual((await sections(page)).at(-1), ['Variations', 'Hide']);
    await page.keyboard.press('Escape');
    await nav(page).getByRole('link', { name: 'Variations hidden, active filter, remove' }).click();
    await hashIs(page, '#/');
    await cardCount(page, 10);
  }));

for (const [width, height] of [[360, 740], [412, 915]]) {
  test(`phone ${width}px: the row wraps inside the page, and the sheet stays inside the viewport and scrolls inside itself`, () =>
    withPage(phone({ viewport: { width, height }, hash: '#/?tags=vegetarian,quick,baking,slow&category=Dinner&variation=false' }), async ({ page }) => {
      await nav(page).getByRole('button', { name: 'Filters, 6 chosen' }).waitFor();
      const row = await page.evaluate(() => ({
        page: document.documentElement.scrollWidth <= window.innerWidth,
        controls: [...document.querySelectorAll('nav[aria-label="Filter recipes"] :is(a, button)')].map((e) => e.getBoundingClientRect()).map((r) => [r.left, r.right, r.height]),
        lines: new Set([...document.querySelectorAll('nav[aria-label="Filter recipes"] :is(a, button)')].map((e) => Math.round(e.getBoundingClientRect().top))).size,
      }));
      assert.ok(row.page, 'the page does not scroll sideways');
      for (const [l, r, h] of row.controls) assert.ok(l >= 0 && r <= width && h >= 44, JSON.stringify([l, r, h]));
      assert.ok(row.lines > 1, 'many chips wrap');
      await openSheet(page);
      const box = await sheet(page).boundingBox();
      assert.ok(box.x >= 0 && box.x + box.width <= width + 0.5 && box.y >= 0 && box.y + box.height <= height + 0.5, `${JSON.stringify(box)} inside ${width}x${height}`);
      const inner = await page.evaluate(() => {
        const b = document.querySelector('.filter-sheet .dialog-body');
        const show = document.querySelector('.filter-sheet-show').getBoundingClientRect();
        return { sideways: b.scrollWidth <= b.clientWidth, show: show.bottom <= window.innerHeight,
          chips: [...document.querySelectorAll('.filter-sheet .pill, .filter-sheet [role="radio"]')].map((e) => e.getBoundingClientRect()).every((r) => r.left >= 0 && r.right <= window.innerWidth && r.height >= 44) };
      });
      assert.deepEqual(inner, { sideways: true, show: true, chips: true });
      assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth));
    }));
}

test('phone: a long list of options scrolls inside the sheet; the footer stays in view', () =>
  withPage(phone(), async ({ page, stub }) => {
    // thirty more tags in no group, as on a real collection
    for (let i = 0; i < 30; i++) {
      stub.addRecipe(detailFromSource({ id: `bb000000-0000-4000-8000-0000000000${String(i).padStart(2, '0')}`, path: `extra-${i}.cook`, slug: `extra-${i}` },
        `---\ntitle: Extra ${i}\ntags: [ingredient-number-${i}, family-favourite-${i}]\ncategories: [Dinner]\n---\nMix @flour{500%g}.\n`));
    }
    await page.reload();
    await filtersButton(page).waitFor();
    await openSheet(page);
    const m = await page.evaluate(() => {
      const b = document.querySelector('.filter-sheet .dialog-body');
      const d = document.querySelector('.filter-sheet').getBoundingClientRect();
      return { scrolls: b.scrollHeight > b.clientHeight, inside: d.top >= 0 && d.bottom <= window.innerHeight, show: document.querySelector('.filter-sheet-show').getBoundingClientRect().bottom <= window.innerHeight };
    });
    assert.deepEqual(m, { scrolls: true, inside: true, show: true });
  }));

test('resizing from 360 to 800 wide swaps to the row of menus and back', () =>
  withPage(phone({ hash: '#/?tags=vegetarian' }), async ({ page, stub }) => {
    await cardCount(page, 3);
    await nav(page).getByRole('button', { name: 'Filters, 1 chosen' }).waitFor();
    const lists = listRequests(stub).length;
    await page.setViewportSize({ width: 800, height: 740 });
    await nav(page).getByRole('button', { name: 'Diet: vegetarian' }).waitFor();
    assert.deepEqual(await nav(page).locator('.filter-menu-btn').allInnerTexts(), ['Category', 'Diet: vegetarian', 'Meal', 'Speed', 'Other tags']);
    assert.equal(await filtersButton(page).count(), 0);
    await page.setViewportSize({ width: 360, height: 740 });
    await filtersButton(page).waitFor();
    assert.equal(await page.locator('.filter-menu-btn').count(), 0);
    assert.equal(await nav(page).count(), 1, 'one filter row');
    assert.equal(listRequests(stub).length, lists, 'a resize asks for nothing');
    // the listener follows the page: leaving Home and coming back leaves one
    await page.goto('/#/r/bread');
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    await page.setViewportSize({ width: 800, height: 740 });
    await page.goBack();
    await nav(page).getByRole('button', { name: 'Diet: vegetarian' }).waitFor();
    await page.setViewportSize({ width: 360, height: 740 });
    await filtersButton(page).waitFor();
  }));

test('phone: the sheet works without counts when /api/facets fails', () =>
  withPage(phone({ allowHttp: [503] }), async ({ page, stub }) => {
    await cardCount(page, 9);
    stub.override('GET', '/api/facets', 503, { error: { code: 'unavailable', message: 'down' } }, 99);
    await page.evaluate(() => { location.hash = '#/?category=Dinner'; });
    await cardCount(page, 4);
    await openSheet(page, { counts: false });
    await showReads(page, 'Show recipes');
    const got = await sections(page);
    assert.ok(got.every(([, o]) => o.every(([, count, , disabled]) => count === null && !disabled)), JSON.stringify(got));
    await chip(page, 'Diet', 'vegetarian').click();
    await page.waitForFunction(() => document.querySelector('.filter-sheet [data-section="group:Diet"] [aria-pressed="true"]')
      && !document.querySelector('.filter-sheet .count'));
    assert.equal(await showButton(page).textContent(), 'Show recipes');
    await showButton(page).click();
    await hashIs(page, '#/?category=Dinner&tags=vegetarian');
    await cardCount(page, 2);
  }));
