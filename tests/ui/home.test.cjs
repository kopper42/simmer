'use strict';
// Home: the recipe list, search and filters (views/home.js). The shell's
// search box and footer are tested in shell.test.cjs.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { detailFromSource } = require('./lib/stub-server.cjs');
after(closeBrowser);

const cards = '.recipe-card';
// the list requests of Home, without its one "has the collection any variation?" request
// (variation=true&limit=1, views/home.js paintResults)
const listRequests = (stub) => stub.requests('GET', '/api/recipes').filter((r) => r.path === '/api/recipes' && !(r.query.variation === 'true' && r.query.limit === '1'));
const cardCount = (page, n) => page.waitForFunction((n) => document.querySelectorAll('.recipe-card').length === n, n);
const tagPills = (page) => page.getByRole('group', { name: 'Tags' }).getByRole('link');

test('list shows every recipe with tags, categories and a stale marker', () =>
  withPage({}, async ({ page }) => {
    await page.locator(cards).first().waitFor();
    assert.deepEqual(await page.locator(`${cards} h2`).allTextContents(), ['Bread', 'Garlic Pasta', 'Old Soup']);
    assert.equal(await page.locator('main .result-count').textContent(), '3 recipes');
    const pasta = page.locator(cards, { hasText: 'Garlic Pasta' });
    assert.equal(await pasta.locator('.tag.tag-cat').textContent(), 'Dinner');
    assert.deepEqual(await pasta.locator('.tag:not(.tag-cat)').allTextContents(), ['quick', 'vegetarian']);
    assert.match(await pasta.textContent(), /Quick weeknight pasta\./);
    assert.match(await pasta.locator('.meta').textContent(), /25 min.*Serves 4/);
    const soup = page.locator(cards, { hasText: 'Old Soup' });
    assert.equal(await soup.locator('.tag.tag-stale').textContent(), 'stale');
    assert.match(await soup.locator('.tag.tag-stale').getAttribute('title'), /NUL byte/);
    // the reason is also there for screen readers, inside the card link
    assert.match(await page.getByRole('link', { name: /Old Soup/ }).textContent(), /cannot be read: file contains a NUL byte/);
    // no stale marker where the server reports none
    assert.equal(await page.locator('.tag-stale').count(), 1);
  }));

test('the whole card is one link to the recipe', () =>
  withPage({}, async ({ page }) => {
    const pasta = page.getByRole('link', { name: /^Garlic Pasta/ });
    await pasta.waitFor();
    assert.equal(await page.locator(`${cards} a, ${cards} button`).count(), 0, 'no nested controls');
    await pasta.click();
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    assert.match(await page.evaluate(() => location.hash), /^#\/r\/4380bdd6/);
  }));

test('search box and tag filter query the API and re-render', () =>
  withPage({}, async ({ page, stub }) => {
    await page.locator(cards).first().waitFor();
    await page.fill('#q', 'bread');
    await waitForRequests(stub, 'GET', '/api/recipes', 2);
    await cardCount(page, 1);
    const last = listRequests(stub).at(-1);
    assert.equal(last.query.q, 'bread');
    assert.equal(last.query.limit, '100');
    assert.equal(await page.locator('main .result-count').textContent(), '1 recipe for “bread”');
    assert.equal(await page.evaluate(() => location.hash), '#/?q=bread');
    assert.equal(await page.title(), 'Search: bread · Simmer');
    await page.fill('#q', '');
    await cardCount(page, 3);
    await page.waitForFunction(() => document.querySelectorAll('.filter-group .pill').length > 1);
    await tagPills(page).filter({ hasText: 'vegetarian' }).click();
    await cardCount(page, 1);
    assert.equal(await page.locator(`${cards} h2`).textContent(), 'Garlic Pasta');
    const q = listRequests(stub).at(-1).query;
    assert.equal(q.tag, 'vegetarian');
    assert.equal(q.limit, '100');
  }));

test('filter pills: All, categories, then tags with counts; one of each active, removable, in the URL', () =>
  withPage({}, async ({ page, stub }) => {
    const nav = page.getByRole('navigation', { name: 'Filter recipes' });
    await nav.getByRole('link', { name: 'All' }).waitFor();
    assert.equal(await nav.getByRole('link', { name: 'All' }).getAttribute('aria-current'), 'true');
    assert.deepEqual(await page.getByRole('group', { name: 'Categories' }).locator('.pill').allInnerTexts(), ['Dinner\n1']);
    assert.deepEqual((await tagPills(page).allInnerTexts()).map((t) => t.replace(/\s+/g, ' ')), ['baking 1', 'quick 1', 'vegetarian 1']);

    // a category, then a tag: both are sent and both are active
    await page.getByRole('group', { name: 'Categories' }).getByRole('link', { name: /^Dinner/ }).click();
    await page.waitForFunction(() => location.hash === '#/?category=Dinner');
    await cardCount(page, 1);
    await tagPills(page).filter({ hasText: 'quick' }).click();
    await page.waitForFunction(() => location.hash === '#/?category=Dinner&tag=quick');
    await page.waitForFunction(() => document.querySelectorAll('.pill[aria-current="true"]').length === 2);
    const q = listRequests(stub).at(-1).query;
    assert.equal(q.category, 'Dinner');
    assert.equal(q.tag, 'quick');
    assert.equal(await nav.getByRole('link', { name: 'All' }).getAttribute('aria-current'), null);
    // the active pill says it removes the filter, and keeps focus after the list repaints
    const active = page.getByRole('link', { name: 'quick (1), active filter, remove' });
    assert.equal(await active.evaluate((e) => e === document.activeElement), true);
    // choosing another tag replaces the active one (one tag at a time)
    await tagPills(page).filter({ hasText: 'vegetarian' }).click();
    await page.waitForFunction(() => location.hash === '#/?category=Dinner&tag=vegetarian');
    // removing the tag keeps the category
    await page.getByRole('link', { name: 'vegetarian (1), active filter, remove' }).click();
    await page.waitForFunction(() => location.hash === '#/?category=Dinner');
    // Back brings the previous filter back
    await page.goBack();
    await page.waitForFunction(() => location.hash === '#/?category=Dinner&tag=vegetarian');
    await page.waitForFunction(() => document.querySelector('.pill[aria-current="true"][data-key="tag:vegetarian"]'));
    // "All" clears both
    await nav.getByRole('link', { name: 'All' }).click();
    await page.waitForFunction(() => location.hash === '#/');
    await cardCount(page, 3);
  }));

test('a bookmarked filtered search loads filtered, and the search field shows the text', () =>
  withPage({ hash: '#/?q=pasta&category=Dinner' }, async ({ page, stub }) => {
    await cardCount(page, 1);
    assert.equal(await page.inputValue('#q'), 'pasta');
    const q = listRequests(stub).at(-1).query;
    assert.equal(q.q, 'pasta');
    assert.equal(q.category, 'Dinner');
    assert.equal(await page.locator('.pill[aria-current="true"]').getAttribute('data-key'), 'category:Dinner');
  }));

test('an active filter the taxonomy does not list still shows and can be removed', () =>
  withPage({ hash: '#/?tag=gone' }, async ({ page }) => {
    await page.getByRole('heading', { name: 'No recipes with these filters' }).waitFor();
    await page.getByRole('link', { name: 'gone, active filter, remove' }).click();
    await cardCount(page, 3);
  }));

test('no results for a search: a friendly empty state with "Clear search"', () =>
  withPage({ hash: '#/?q=zzz' }, async ({ page }) => {
    await page.getByRole('heading', { name: 'No recipes match “zzz”' }).waitFor();
    assert.equal(await page.locator('main .result-count').textContent(), 'No recipes found.');
    // the filters stay, to try another one
    assert.ok(await page.getByRole('navigation', { name: 'Filter recipes' }).isVisible());
    await page.getByRole('button', { name: 'Clear search' }).click();
    await cardCount(page, 3);
    assert.equal(await page.evaluate(() => location.hash), '#/');
    assert.equal(await page.inputValue('#q'), '');
  }));

test('no results with a search and a filter offers both ways out', () =>
  withPage({ hash: '#/?q=bread&tag=quick' }, async ({ page }) => {
    await page.getByRole('heading', { name: 'No recipes match “bread”' }).waitFor();
    assert.match(await page.locator('.empty-state p').textContent(), /remove the tag “quick” filter/);
    await page.getByRole('link', { name: 'Clear filters' }).click();
    await page.waitForFunction(() => location.hash === '#/?q=bread');
    await cardCount(page, 1);
  }));

test('empty collection: "No recipes yet" with "Add recipe" when logged in, "Log in" when not', async () => {
  await withPage({ login: 'alice' }, async ({ page, stub }) => {
    stub.recipes.clear();
    await page.reload();
    await page.getByRole('heading', { name: 'No recipes yet' }).waitFor();
    assert.equal(await page.locator('main').getByRole('link', { name: 'Add recipe' }).getAttribute('href'), '#/new');
    assert.equal(await page.getByRole('navigation', { name: 'Filter recipes' }).count(), 0, 'no filters for an empty collection');
    assert.equal(await page.locator('main .result-count').isVisible(), false);
  });
  await withPage({}, async ({ page, stub }) => {
    stub.recipes.clear();
    await page.reload();
    await page.getByRole('heading', { name: 'No recipes yet' }).waitFor();
    assert.equal(await page.locator('main').getByRole('link', { name: 'Add recipe' }).count(), 0);
    assert.equal(await page.locator('main').getByRole('link', { name: 'Log in' }).getAttribute('href'), '#/login?next=%23%2Fnew');
  });
});

test('a slow answer never overwrites a newer one', () =>
  withPage({}, async ({ page, stub }) => {
    await cardCount(page, 3);
    let release;
    const gate = new Promise((r) => { release = r; });
    await page.route((u) => u.pathname === '/api/recipes' && u.searchParams.get('q') === 'garlic', async (route) => { await gate; await route.continue(); });
    await page.evaluate(() => { location.hash = '#/?q=garlic'; });
    await waitForRequests(stub, 'GET', '/api/recipes', 1);
    await page.waitForFunction(() => document.querySelector('.home-results.is-updating'));
    await page.evaluate(() => { location.hash = '#/?q=bread'; });
    await page.waitForFunction(() => document.querySelectorAll('.recipe-card').length === 1 && document.querySelector('.recipe-card h2').textContent === 'Bread');
    release();
    await page.waitForTimeout(200);
    // the older search was cancelled in the browser when the newer one started: it never reached
    // the server, and its answer cannot come back
    await waitForRequests(stub, 'GET', '/api/recipes', 2);
    assert.equal(stub.log.filter((r) => r.path === '/api/recipes' && r.query.q === 'garlic').length, 0);
    assert.equal(await page.locator(`${cards} h2`).textContent(), 'Bread');
    assert.equal(await page.locator('main .result-count').textContent(), '1 recipe for “bread”');
  }));

test('list errors (503) are shown instead of an empty page', () =>
  withPage({ allowHttp: [503], stub: {} }, async ({ page, stub }) => {
    await page.locator(cards).first().waitFor();
    stub.override('GET', '/api/recipes', 503, { error: { code: 'unavailable', message: 'database unavailable' } });
    await page.fill('#q', 'x');
    await page.locator('main .banner', { hasText: 'Temporarily unavailable: database unavailable' }).waitFor();
    assert.equal(await page.locator(cards).count(), 0);
    // "Try again" asks again for the same search
    await page.getByRole('button', { name: 'Try again' }).click();
    await page.locator('main .result-count:not([hidden])').waitFor();
    assert.equal(await page.locator('main .banner').count(), 0);
    assert.equal(listRequests(stub).at(-1).query.q, 'x');
  }));

test('a failed first load shows the error with "Try again"', () =>
  withPage({ allowHttp: [503] }, async ({ page, stub }) => {
    stub.override('GET', '/api/recipes', 503, { error: { code: 'unavailable', message: 'database unavailable' } });
    await page.reload();
    await page.locator('main .banner', { hasText: 'database unavailable' }).waitFor();
    await page.getByRole('button', { name: 'Try again' }).click();
    await cardCount(page, 3);
  }));

// ---- layout toggle (Cards / List), kept in localStorage `simmer-home-view` ----------------------

const layout = (page) => page.getByRole('group', { name: 'Layout' });
const pressed = (page) => Promise.all(['Cards', 'List'].map((n) => layout(page).getByRole('button', { name: n, exact: true }).getAttribute('aria-pressed')));
const isList = (page) => page.locator('main ul.recipe-grid').evaluate((u) => u.classList.contains('is-list'));

test('layout toggle: Cards by default; List repaints from the last answer without asking again, keeps focus, and is saved', () =>
  withPage({}, async ({ page, stub }) => {
    await cardCount(page, 3);
    // the count and the toggle share the toolbar
    assert.equal(await page.locator('main .home-toolbar .result-count').count(), 1);
    assert.equal(await page.locator('main .home-toolbar .view-toggle[role="group"]').getAttribute('aria-label'), 'Layout');
    // icons with no words on the page, at every width: the name is the tooltip and the accessible name
    assert.deepEqual(await layout(page).getByRole('button').evaluateAll((bs) => bs.map((b) => [b.getAttribute('aria-label'), b.title, b.textContent])),
      [['Cards', 'Cards', ''], ['List', 'List', '']]);
    assert.deepEqual(await pressed(page), ['true', 'false']);
    assert.equal(await isList(page), false);
    assert.equal(await page.evaluate(() => localStorage.getItem('simmer-home-view')), null);
    const before = listRequests(stub).length;
    const hash = await page.evaluate(() => location.hash);

    const list = layout(page).getByRole('button', { name: 'List', exact: true });
    assert.equal(await list.getAttribute('data-view'), 'list');
    await list.click();
    await page.waitForFunction(() => document.querySelector('main ul.recipe-grid.is-list'));
    assert.deepEqual(await pressed(page), ['false', 'true']);
    assert.equal(await page.evaluate(() => localStorage.getItem('simmer-home-view')), 'list');
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.view), 'list', 'focus stays on the clicked button');
    await page.waitForTimeout(100);
    assert.equal(listRequests(stub).length, before, 'no new GET /api/recipes');
    assert.equal(await page.evaluate(() => location.hash), hash, 'not in the URL');
    // the cards are the same cards, laid out as rows
    assert.deepEqual(await page.locator(`${cards} h2`).allTextContents(), ['Bread', 'Garlic Pasta', 'Old Soup']);
    const pasta = page.locator(cards, { hasText: 'Garlic Pasta' });
    assert.match(await pasta.locator('.meta').textContent(), /25 min.*Serves 4/);
    assert.equal(await pasta.locator('.tags .tag.tag-cat').textContent(), 'Dinner');

    // and back to Cards
    const grid = layout(page).getByRole('button', { name: 'Cards', exact: true });
    assert.equal(await grid.getAttribute('data-view'), 'grid');
    await grid.click();
    await page.waitForFunction(() => !document.querySelector('main ul.recipe-grid.is-list'));
    assert.deepEqual(await pressed(page), ['true', 'false']);
    assert.equal(await page.evaluate(() => localStorage.getItem('simmer-home-view')), 'grid');
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.view), 'grid');
    assert.equal(listRequests(stub).length, before);
  }));

test('layout toggle: the choice survives a reload and a search or filter change; an unknown saved value means Cards', () =>
  withPage({}, async ({ page }) => {
    await cardCount(page, 3);
    await layout(page).getByRole('button', { name: 'List', exact: true }).click();
    await page.waitForFunction(() => document.querySelector('main ul.recipe-grid.is-list'));
    await page.reload();
    await cardCount(page, 3);
    assert.equal(await isList(page), true, 'kept across a reload');
    assert.deepEqual(await pressed(page), ['false', 'true']);
    // a search (update(), not show()) keeps it
    await page.fill('#q', 'bread');
    await cardCount(page, 1);
    assert.equal(await isList(page), true, 'kept across a search');
    await page.fill('#q', '');
    await cardCount(page, 3);
    await page.waitForFunction(() => document.querySelectorAll('.filter-group .pill').length > 1);
    await tagPills(page).filter({ hasText: 'vegetarian' }).click();
    await cardCount(page, 1);
    assert.equal(await isList(page), true, 'kept across a filter');
    assert.deepEqual(await pressed(page), ['false', 'true']);
    // a value the app does not know falls back to Cards
    await page.evaluate(() => localStorage.setItem('simmer-home-view', 'tiles'));
    await page.reload();
    await cardCount(page, 1);
    assert.equal(await isList(page), false);
    assert.deepEqual(await pressed(page), ['true', 'false']);
  }));

test('layout toggle: not shown when nothing matches, back once results return', () =>
  withPage({ hash: '#/?q=zzz' }, async ({ page }) => {
    await page.getByRole('heading', { name: 'No recipes match “zzz”' }).waitFor();
    assert.equal(await layout(page).count(), 0, 'no Layout group on the empty state');
    assert.equal(await page.locator('main .view-toggle:visible').count(), 0);
    await page.getByRole('button', { name: 'Clear search' }).click();
    await cardCount(page, 3);
    await layout(page).getByRole('button', { name: 'List', exact: true }).waitFor();
    assert.deepEqual(await pressed(page), ['true', 'false']);
  }));

// ---- wide screens: the Cards layout widens the page for four and five cards in a row -------------
// Contract: `div.page.home` carries data-layout ("grid" | "list"), also while loading. In Cards the
// page, the top bar and the grid grow to a 1760px column (a 1808px box with the 24px gutters);
// columns: 1 below 600px, 2 from 600, 3 from 960, 4 from 1340, 5 from 1680, never more. The List
// layout and every other screen keep the 1080px column (a 1128px box).

const PASTA = '4380bdd6-9afa-53d0-b469-947a22366a98';
const WIDE = 1808; // 1760 + 2 x 24
const NARROW = 1128; // 1080 + 2 x 24

/** Nine more recipes (12 with the fixture's three): two full rows of five and a start of a third. */
function addExtras(stub) {
  for (let i = 1; i <= 9; i++) {
    const n = String(i).padStart(2, '0');
    stub.addRecipe(detailFromSource({ id: `extra-${n}`, path: `extra-${n}.cook`, slug: `extra-${n}`, created_at: '2026-11-01T10:00:00Z' },
      `---\ntitle: Extra ${n}\ndescription: One more recipe to fill the rows.\nservings: 2\ncook time: 10 minutes\n---\n\nBoil @water{1%l} in a #pot{}.\n`));
  }
}
/** The home page with 12 recipes at a viewport width. */
const wideHome = (width, fn, options = {}) =>
  withPage({ viewport: { width, height: 900 }, ...options }, async (ctx) => {
    addExtras(ctx.stub);
    await ctx.page.reload();
    await cardCount(ctx.page, 12);
    await fn(ctx);
  });

/**
 * What is on screen, measured from the rendered boxes: `columns` is the number of distinct left
 * edges among the cards of the first row, `lefts` the same over all cards.
 */
const measure = (page) => page.evaluate(() => {
  const box = (e) => { const r = e.getBoundingClientRect(); return { left: r.left, right: r.right, top: r.top, width: r.width }; };
  const distinct = (bs) => new Set(bs.map((b) => Math.round(b.left))).size;
  const cards = [...document.querySelectorAll('main ul.recipe-grid .recipe-card')].map(box);
  const inner = document.querySelector('.topbar-inner');
  const pad = getComputedStyle(inner);
  const innerBox = box(inner);
  const pageEl = document.querySelector('main .page');
  const pill = document.querySelector('.filter-row .pill');
  return {
    vw: document.documentElement.clientWidth,
    layout: pageEl.getAttribute('data-layout'),
    columns: distinct(cards.filter((c) => Math.abs(c.top - cards[0].top) < 1)),
    lefts: distinct(cards),
    cardMin: Math.min(...cards.map((c) => c.width)),
    cardMax: Math.max(...cards.map((c) => c.width)),
    cardLeft: cards[0].left,
    cardRight: Math.max(...cards.map((c) => c.right)),
    page: box(pageEl),
    topbar: innerBox,
    // where the top bar's content starts and ends: its box without the gutters
    topbarLeft: innerBox.left + parseFloat(pad.paddingLeft),
    topbarRight: innerBox.right - parseFloat(pad.paddingRight),
    topbarFirstLeft: box([...inner.children].find((c) => !c.hidden)).left,
    pillLeft: pill ? box(pill).left : null,
    overflow: document.documentElement.scrollWidth > window.innerWidth,
  };
});
const centred = (m, what) => assert.ok(Math.abs(m.page.left - (m.vw - m.page.right)) <= 1, `${what}: the page is centred (${m.page.left} left, ${m.vw - m.page.right} right)`);

for (const [width, cols] of [[360, 1], [599, 1], [600, 2], [959, 2], [960, 3], [1280, 3], [1339, 3], [1340, 4], [1500, 4], [1679, 4], [1680, 5], [1920, 5], [2560, 5]]) {
  test(`cards layout at ${width}px: ${cols} column${cols > 1 ? 's' : ''}`, () =>
    wideHome(width, async ({ page }) => {
      const m = await measure(page);
      assert.equal(m.layout, 'grid');
      assert.equal(m.columns, cols, `first row: ${JSON.stringify(m)}`);
      assert.equal(m.lefts, cols, 'every row uses the same columns');
      assert.equal(m.overflow, false, 'no sideways scroll');
      assert.ok(m.page.width <= WIDE + 0.5, `the page box is at most ${WIDE}px (${m.page.width})`);
      assert.ok(m.topbar.width <= WIDE + 0.5, `the top bar is at most ${WIDE}px (${m.topbar.width})`);
      centred(m, `${width}px`);
      if (width >= 1280) {
        assert.ok(m.cardMin >= 290 && m.cardMax <= 425, `cards are 290 to 425px wide (${m.cardMin} to ${m.cardMax})`);
        assert.ok(m.cardMax - m.cardMin <= 1, 'all cards have one width');
      }
      if (width === 2560) {
        // the column stops growing: 1760px of cards in the middle of the screen
        assert.ok(Math.abs(m.page.width - WIDE) <= 0.5, `the page box is ${WIDE}px (${m.page.width})`);
        assert.ok(Math.abs((m.cardRight - m.cardLeft) - 1760) <= 1, `the grid is 1760px wide (${m.cardRight - m.cardLeft})`);
      }
    }));
}

test('cards layout at 1920px: the cards, the filter row and the top bar share one left and right edge', () =>
  wideHome(1920, async ({ page }) => {
    await page.locator('.filter-row .pill').first().waitFor();
    const m = await measure(page);
    assert.equal(m.columns, 5);
    // the filter row bleeds into the gutters (negative margin) and pads itself back, so its first
    // pill, not its box, is what lines up with the cards
    assert.ok(Math.abs(m.pillLeft - m.cardLeft) <= 2, `first pill ${m.pillLeft} and first card ${m.cardLeft}`);
    assert.ok(Math.abs(m.topbarLeft - m.cardLeft) <= 2, `top bar content ${m.topbarLeft} and first card ${m.cardLeft}`);
    assert.ok(Math.abs(m.topbarFirstLeft - m.cardLeft) <= 2, `first thing in the top bar ${m.topbarFirstLeft} and first card ${m.cardLeft}`);
    assert.ok(Math.abs(m.topbarRight - m.cardRight) <= 2, `top bar content ends at ${m.topbarRight}, the last card at ${m.cardRight}`);
    assert.ok(Math.abs(m.topbar.width - m.page.width) <= 1, 'the top bar is as wide as the page');
  }));

for (const width of [1280, 1500, 1679]) {
  test(`list layout at ${width}px: one column of rows in the 1080px column`, () =>
    wideHome(width, async ({ page }) => {
      await layout(page).getByRole('button', { name: 'List', exact: true }).click();
      await page.waitForFunction(() => document.querySelector('main ul.recipe-grid.is-list'));
      const l = await measure(page);
      assert.deepEqual([l.layout, l.columns, l.lefts], ['list', 1, 1]);
      assert.ok(l.page.width <= NARROW + 0.5 && l.topbar.width <= NARROW + 0.5, `page ${l.page.width}, top bar ${l.topbar.width}`);
      assert.ok(Math.abs(l.topbarLeft - l.cardLeft) <= 2, 'the top bar and the rows share the left edge');
      assert.equal(l.overflow, false, 'no sideways scroll');
      centred(l, `list at ${width}px`);
    }));
}

for (const width of [1680, 1920, 2560]) {
  test(`list layout at ${width}px: two columns of rows in the wide column, read across then down`, () =>
    wideHome(width, async ({ page }) => {
      const before = await page.locator('.home-toolbar .segmented, .home-toolbar [role="group"]').first().boundingBox();
      await layout(page).getByRole('button', { name: 'List', exact: true }).click();
      await page.waitForFunction(() => document.querySelector('main ul.recipe-grid.is-list'));
      const l = await measure(page);
      assert.deepEqual([l.layout, l.columns, l.lefts], ['list', 2, 2]);
      assert.ok(l.page.width <= WIDE + 0.5 && l.page.width > NARROW, `the page box is wide (${l.page.width})`);
      assert.ok(Math.abs(l.topbar.width - l.page.width) <= 1, 'the top bar is as wide as the page');
      assert.ok(l.cardMin >= 720 && l.cardMax - l.cardMin <= 1, `rows are at least 720px wide and equal (${l.cardMin} to ${l.cardMax})`);
      assert.ok(Math.abs(l.topbarLeft - l.cardLeft) <= 2, 'the top bar and the rows share the left edge');
      assert.ok(Math.abs(l.topbarRight - l.cardRight) <= 2, 'the top bar and the rows share the right edge');
      assert.ok(Math.abs(l.pillLeft - l.cardLeft) <= 2, 'the filter row and the rows share the left edge');
      assert.equal(l.overflow, false, 'no sideways scroll');
      centred(l, `list at ${width}px`);
      // across, then down: the second recipe is to the right of the first, the third under the first
      const pos = await page.evaluate(() => [...document.querySelectorAll('main ul.recipe-grid > li')].slice(0, 3).map((li) => { const r = li.getBoundingClientRect(); return [Math.round(r.left), Math.round(r.top)]; }));
      assert.ok(pos[1][0] > pos[0][0] && pos[1][1] === pos[0][1], `the second row is beside the first (${JSON.stringify(pos)})`);
      assert.ok(pos[2][0] === pos[0][0] && pos[2][1] > pos[0][1], `the third row is under the first (${JSON.stringify(pos)})`);
      // the foot is still beside the head, not under it
      const beside = await page.evaluate(() => { const c = document.querySelector('main ul.recipe-grid .recipe-card'); const h = c.querySelector('.recipe-card-head').getBoundingClientRect(); const f = c.querySelector('.recipe-card-foot').getBoundingClientRect(); return f.left >= h.right - 1; });
      assert.ok(beside, 'time, servings and labels stay to the right of the title');
      // the switch has not moved from under the pointer
      const after = await page.locator('.home-toolbar .segmented, .home-toolbar [role="group"]').first().boundingBox();
      assert.ok(Math.abs(after.x - before.x) <= 1, `the Cards / List switch stays put (${before.x} then ${after.x})`);
    }));
}

test('list layout at 1920px is wide like Cards; back to Cards restores five columns', () =>
  wideHome(1920, async ({ page }) => {
    assert.equal((await measure(page)).columns, 5);
    await layout(page).getByRole('button', { name: 'List', exact: true }).click();
    await page.waitForFunction(() => document.querySelector('main ul.recipe-grid.is-list'));
    const l = await measure(page);
    assert.equal(l.layout, 'list');
    assert.equal(l.columns, 2);
    assert.ok(Math.abs(l.page.width - WIDE) <= 0.5, `the page box is ${WIDE}px (${l.page.width})`);
    assert.ok(Math.abs(l.topbar.width - WIDE) <= 0.5, `the top bar is ${WIDE}px (${l.topbar.width})`);
    centred(l, 'list');

    await layout(page).getByRole('button', { name: 'Cards', exact: true }).click();
    await page.waitForFunction(() => !document.querySelector('main ul.recipe-grid.is-list'));
    const g = await measure(page);
    assert.equal(g.layout, 'grid');
    assert.equal(g.columns, 5);
    assert.ok(Math.abs(g.page.width - WIDE) <= 0.5, `the page box is ${WIDE}px again (${g.page.width})`);
    assert.ok(Math.abs(g.topbar.width - WIDE) <= 0.5, `the top bar is ${WIDE}px again (${g.topbar.width})`);

    // the saved List layout comes back the same after a reload
    await layout(page).getByRole('button', { name: 'List', exact: true }).click();
    await page.reload();
    await cardCount(page, 12);
    const r = await measure(page);
    assert.deepEqual([r.layout, r.columns, r.lefts], ['list', 2, 2]);
    assert.ok(Math.abs(r.page.width - WIDE) <= 0.5 && Math.abs(r.topbar.width - WIDE) <= 0.5, `page ${r.page.width}, top bar ${r.topbar.width}`);
  }));

test('a recipe page at 1920px keeps the 1080px column, also when opened from the wide card grid', () =>
  wideHome(1920, async ({ page }) => {
    const narrow = async (what) => {
      const b = await page.evaluate(() => ({
        page: document.querySelector('main .page').getBoundingClientRect().width,
        topbar: document.querySelector('.topbar-inner').getBoundingClientRect().width,
        home: document.querySelectorAll('.page.home').length,
      }));
      assert.equal(b.home, 0);
      assert.ok(b.page <= NARROW + 0.5, `${what}: the page box is at most ${NARROW}px (${b.page})`);
      assert.ok(b.topbar <= NARROW + 0.5, `${what}: the top bar is at most ${NARROW}px (${b.topbar})`);
    };
    // opened from the card grid: the wide column goes away with the home page
    await page.getByRole('link', { name: /^Garlic Pasta/ }).click();
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    await narrow('from the grid');
    // loaded directly
    await page.reload();
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    assert.match(await page.evaluate(() => location.hash), new RegExp('^#/r/' + PASTA));
    await narrow('loaded directly');
    // and Back to the collection is wide again
    await page.goBack();
    await cardCount(page, 12);
    const m = await measure(page);
    assert.equal(m.columns, 5);
    assert.ok(Math.abs(m.page.width - WIDE) <= 0.5, `the page box is ${WIDE}px again (${m.page.width})`);
  }));

for (const [width, shown, cols] of [[1280, 6, 3], [1500, 8, 4], [1920, 10, 5]]) {
  test(`loading at ${width}px: ${shown} of the ten card skeletons show, two full rows of ${cols}`, () =>
    withPage({ viewport: { width, height: 900 } }, async ({ page }) => {
      let release;
      const gate = new Promise((r) => { release = r; });
      await page.route('**/api/recipes?*', async (route) => { await gate; await route.continue(); });
      await page.reload();
      await page.locator('main .loading[aria-busy="true"] .grid-cards.home-skeleton').waitFor();
      const s = await page.evaluate(() => {
        const kids = [...document.querySelector('.grid-cards.home-skeleton').children];
        const seen = kids.filter((k) => getComputedStyle(k).display !== 'none' && k.getClientRects().length);
        const rects = seen.map((k) => k.getBoundingClientRect());
        const pageEl = document.querySelector('div.page.home');
        return {
          total: kids.length, shown: seen.length,
          // the hidden ones are the last ones
          firstHidden: kids.findIndex((k) => getComputedStyle(k).display === 'none'),
          cols: new Set(rects.map((r) => Math.round(r.left))).size,
          rows: new Set(rects.map((r) => Math.round(r.top))).size,
          layout: pageEl.getAttribute('data-layout'),
          page: pageEl.getBoundingClientRect().width,
        };
      });
      assert.equal(s.total, 10);
      assert.equal(s.shown, shown);
      assert.equal(s.firstHidden, shown === 10 ? -1 : shown);
      assert.deepEqual([s.cols, s.rows], [cols, 2], 'two full rows');
      assert.equal(s.layout, 'grid', 'data-layout is there while loading');
      assert.ok(s.page <= WIDE + 0.5 && (width < WIDE || Math.abs(s.page - WIDE) <= 0.5), `the page is already wide while loading (${s.page})`);
      release();
      await cardCount(page, 3);
      assert.equal(await page.locator('main .home-skeleton').count(), 0);
    }));
}

for (const [width, cols] of [[1500, 1], [1920, 2]]) test(`loading in the List layout at ${width}px: data-layout="list" and ${cols} column${cols > 1 ? 's' : ''} of row skeletons from the start`, () =>
  withPage({ viewport: { width, height: 900 } }, async ({ page }) => {
    await cardCount(page, 3);
    await page.evaluate(() => localStorage.setItem('simmer-home-view', 'list'));
    let release;
    const gate = new Promise((r) => { release = r; });
    await page.route('**/api/recipes?*', async (route) => { await gate; await route.continue(); });
    await page.reload();
    await page.locator('main .loading[aria-busy="true"] .home-skeleton-list').waitFor();
    const s = await page.evaluate(() => {
      const pageEl = document.querySelector('div.page.home');
      const rows = [...document.querySelectorAll('.home-skeleton-list > *')].map((e) => e.getBoundingClientRect());
      return { layout: pageEl.getAttribute('data-layout'), page: pageEl.getBoundingClientRect().width, topbar: document.querySelector('.topbar-inner').getBoundingClientRect().width, cardSkeletons: document.querySelectorAll('.grid-cards.home-skeleton').length,
        cols: new Set(rows.map((r) => Math.round(r.left))).size, rows: new Set(rows.map((r) => Math.round(r.top))).size };
    });
    assert.equal(s.layout, 'list');
    assert.equal(s.cardSkeletons, 0);
    assert.deepEqual([s.cols, s.rows], [cols, 6 / cols], 'six row skeletons in full rows');
    if (cols === 1) assert.ok(s.page <= NARROW + 0.5 && s.topbar <= NARROW + 0.5, `page ${s.page}, top bar ${s.topbar}`);
    else assert.ok(Math.abs(s.page - WIDE) <= 0.5 && Math.abs(s.topbar - WIDE) <= 0.5, `page ${s.page}, top bar ${s.topbar}`);
    release();
    await cardCount(page, 3);
    assert.equal(await page.locator('div.page.home').getAttribute('data-layout'), 'list');
  }));

test('data-layout follows the toggle, also on the empty state', () =>
  withPage({}, async ({ page }) => {
    await cardCount(page, 3);
    const attr = () => page.locator('div.page.home').getAttribute('data-layout');
    assert.equal(await attr(), 'grid');
    await layout(page).getByRole('button', { name: 'List', exact: true }).click();
    assert.equal(await attr(), 'list');
    // a search with no results has no list on screen; the page still says which layout is chosen
    await page.fill('#q', 'zzz');
    await page.getByRole('heading', { name: 'No recipes match “zzz”' }).waitFor();
    assert.equal(await attr(), 'list');
    await page.getByRole('button', { name: 'Clear search' }).click();
    await cardCount(page, 3);
    await layout(page).getByRole('button', { name: 'Cards', exact: true }).click();
    assert.equal(await attr(), 'grid');
  }));

test('card pictures: the thumbnail alone in both layouts (no srcset or sizes)', () =>
  withPage({ stub: { pictures: true }, allowHttp: [404] }, async ({ page }) => {
    await page.locator(cards).first().waitFor();
    const imgs = page.locator(`${cards} .recipe-card-media img`);
    await imgs.first().waitFor();
    const hints = () => imgs.evaluateAll((is) => [...new Set(is.flatMap((i) => [i.getAttribute('srcset'), i.getAttribute('sizes')]))]);
    assert.ok(await imgs.count() >= 3, 'several cards have a picture');
    assert.deepEqual(await hints(), [null]);
    await layout(page).getByRole('button', { name: 'List', exact: true }).click();
    await page.waitForFunction(() => document.querySelector('main ul.recipe-grid.is-list'));
    assert.deepEqual(await hints(), [null]);
    // painted as a list from the start (the saved choice)
    await page.reload();
    await imgs.first().waitFor();
    assert.deepEqual(await hints(), [null]);
  }));

// ---- Ask (the general panel: views/recipe-ask.js without a recipe) -----------------------------

/** Open the general Ask panel from the home toolbar and return it. */
async function openHomeAsk(page) {
  await page.locator('main .home-toolbar').getByRole('button', { name: 'Ask', exact: true }).click();
  const d = page.getByRole('dialog', { name: 'Ask a question' });
  await d.waitFor();
  return d;
}

test('ask: the toolbar opens the general panel; it asks /api/ask and keeps its own conversation', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    await cardCount(page, 3);
    const d = await openHomeAsk(page);
    assert.match(await d.locator('.ask-note').textContent(), /AI answer, check it/);
    assert.match(await d.locator('.ask-empty').textContent(), /It does not see your recipes\./);
    assert.equal(await page.evaluate(() => document.activeElement.name), 'question', 'focus starts in the question field');
    await d.getByLabel('Your question').fill('How long do I rest dough?');
    await d.getByRole('button', { name: 'Ask', exact: true }).click();
    await d.locator('.bubble.assistant:not(.is-pending)').waitFor();
    assert.equal(await d.locator('.msg-meta').first().textContent(), 'AI answer · stub-model');
    await d.getByLabel('Your question').fill('And in the fridge?');
    await d.getByLabel('Your question').press('Enter');
    await d.locator('.bubble.assistant:not(.is-pending)').nth(1).waitFor();
    const asks = stub.log.filter((r) => r.method === 'POST' && r.path.endsWith('/ask'));
    assert.deepEqual(asks.map((r) => r.path), ['/api/ask', '/api/ask']);
    assert.deepEqual(asks[0].body, { question: 'How long do I rest dough?', history: [] });
    assert.deepEqual(asks[1].body.history.map((h) => [h.role, h.content.slice(0, 4)]), [['user', 'How '], ['assistant', 'Yes.']]);
    await page.keyboard.press('Escape');
    await d.waitFor({ state: 'detached' });
    // a recipe's Ask starts empty and asks about the recipe; the general conversation is still there afterwards
    await page.evaluate(() => { location.hash = '#/r/bread'; });
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    await page.getByRole('button', { name: 'Ask', exact: true }).click();
    const r = page.getByRole('dialog', { name: 'Ask about this recipe' });
    await r.waitFor();
    assert.equal(await r.locator('.bubble').count(), 0);
    await r.getByLabel('Your question').fill('Spelt?');
    await r.getByLabel('Your question').press('Enter');
    await r.locator('.bubble.assistant:not(.is-pending)').waitFor();
    const last = stub.log.filter((x) => x.method === 'POST' && x.path.endsWith('/ask')).at(-1);
    assert.match(last.path, /^\/api\/recipes\/[^/]+\/ask$/);
    assert.deepEqual(last.body.history, []);
    await page.keyboard.press('Escape');
    await r.waitFor({ state: 'detached' });
    await page.evaluate(() => { location.hash = '#/'; });
    await cardCount(page, 3);
    assert.equal(await (await openHomeAsk(page)).locator('.bubble').count(), 4);
  }));

test('ask: "New conversation" empties the panel, the next question goes without the earlier turns, Undo brings them back', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    await cardCount(page, 3);
    const d = await openHomeAsk(page);
    const fresh = d.getByRole('button', { name: 'New conversation' });
    const q = d.getByLabel('Your question');
    const ask = async (text, n) => {
      await q.fill(text);
      await q.press('Enter');
      await d.locator('.bubble.assistant:not(.is-pending)').nth(n).waitFor();
    };
    const histories = () => stub.log.filter((r) => r.method === 'POST' && r.path === '/api/ask').map((r) => r.body.history.length);
    // nothing asked yet: nothing to clear, no button
    assert.equal(await fresh.count(), 0);
    await ask('How long do I rest dough?', 0);
    // in the header, before Close, with its name as the tooltip
    assert.deepEqual(await d.locator('.dialog-head button').evaluateAll((bs) => bs.map((b) => b.getAttribute('aria-label'))), ['New conversation', 'Close']);
    assert.equal(await fresh.getAttribute('title'), 'New conversation');
    // Undo: the conversation is back, and the next question carries it
    await q.fill('And in the');
    await fresh.click();
    assert.equal(await d.locator('.bubble').count(), 0);
    assert.equal(await d.locator('.ask-empty').isVisible(), true);
    assert.equal(await fresh.count(), 0, 'the button goes with the conversation');
    assert.equal(await q.inputValue(), 'And in the', 'the question being typed stays');
    assert.equal(await page.evaluate(() => document.activeElement.name), 'question');
    assert.match(await d.getByRole('status').textContent(), /Conversation cleared\./);
    await d.getByRole('button', { name: 'Undo' }).click();
    assert.equal(await d.locator('.bubble').count(), 2);
    assert.equal(await d.locator('.ask-cleared').isVisible(), false);
    assert.equal(await fresh.count(), 1);
    await ask('And in the fridge?', 1);
    assert.deepEqual(histories(), [0, 2]);
    // cleared for good: the next question starts fresh, and the offer to undo ends with it
    await fresh.click();
    await d.getByRole('button', { name: 'Undo' }).waitFor();
    await ask('Can I freeze cooked rice?', 0);
    assert.deepEqual(histories(), [0, 2, 0]);
    assert.equal(await d.getByRole('button', { name: 'Undo' }).count(), 0);
    assert.equal(await d.locator('.bubble').count(), 2);
    // cleared, then closed: it stays cleared
    await fresh.click();
    await page.keyboard.press('Escape');
    await d.waitFor({ state: 'detached' });
    const again = await openHomeAsk(page);
    assert.equal(await again.locator('.bubble').count(), 0);
    assert.equal(await again.getByRole('button', { name: 'Undo' }).count(), 0);
  }));

test('ask: a recipe\'s panel has "New conversation" too, and it leaves the general conversation alone', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    await cardCount(page, 3);
    const d = await openHomeAsk(page);
    await d.getByLabel('Your question').fill('How long do I rest dough?');
    await d.getByLabel('Your question').press('Enter');
    await d.locator('.bubble.assistant:not(.is-pending)').waitFor();
    await page.keyboard.press('Escape');
    await d.waitFor({ state: 'detached' });
    await page.evaluate(() => { location.hash = '#/r/bread'; });
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    await page.getByRole('button', { name: 'Ask', exact: true }).click();
    const r = page.getByRole('dialog', { name: 'Ask about this recipe' });
    await r.waitFor();
    const q = r.getByLabel('Your question');
    await q.fill('Spelt?');
    await q.press('Enter');
    await r.locator('.bubble.assistant:not(.is-pending)').waitFor();
    await r.getByRole('button', { name: 'New conversation' }).click();
    assert.equal(await r.locator('.bubble').count(), 0);
    await q.fill('Rye?');
    await q.press('Enter');
    await r.locator('.bubble.assistant:not(.is-pending)').waitFor();
    const last = stub.log.filter((x) => x.method === 'POST' && x.path.endsWith('/ask')).at(-1);
    assert.match(last.path, /^\/api\/recipes\/[^/]+\/ask$/);
    assert.deepEqual(last.body.history, []);
    await page.keyboard.press('Escape');
    await r.waitFor({ state: 'detached' });
    await page.evaluate(() => { location.hash = '#/'; });
    await cardCount(page, 3);
    assert.equal(await (await openHomeAsk(page)).locator('.bubble').count(), 2);
  }));

test('ask: not offered to a visitor who may not use the AI; a session that ended leads to the login; Ask stays when nothing matches', async () => {
  await withPage({}, async ({ page, stub }) => {
    await cardCount(page, 3);
    assert.equal(await page.locator('.home-ask').isVisible(), false, 'under shared the AI needs a login');
    assert.equal(stub.log.filter((r) => r.path.endsWith('/ask')).length, 0);
  });
  await withPage({ login: 'alice', allowHttp: [401] }, async ({ page, stub }) => {
    await cardCount(page, 3);
    const d = await openHomeAsk(page);
    stub.sessions.clear(); // the session ended on the server while the panel was open
    await d.getByLabel('Your question').fill('How long do I rest dough?');
    await d.getByLabel('Your question').press('Enter');
    const alert = d.getByRole('alert');
    await alert.waitFor();
    assert.match(await alert.textContent(), /your session has expired/);
    assert.equal(await alert.getByRole('link', { name: 'Log in' }).getAttribute('href'), '#/login?next=%23%2F');
  });
  await withPage({ hash: '#/?q=zzz', login: 'alice' }, async ({ page }) => {
    await page.getByRole('heading', { name: 'No recipes match “zzz”' }).waitFor();
    await (await openHomeAsk(page)).getByLabel('Your question').waitFor();
  });
});

// ---- start-up: the list is asked for next to GET /api/me where the visitor could read before ----

test('start-up: an early list request that comes after Home is shown is not kept for a later showing', () =>
  withPage({}, async ({ page, stub }) => {
    await cardCount(page, 3);
    // When GET /api/me answers before the Home module is loaded, Home asks for the list itself
    // and the early request (router.preload) comes after it. The browser chooses that order, so
    // the late call is made here outright.
    const before = listRequests(stub).length;
    await page.evaluate(async () => { (await import('/assets/js/views/home.js')).prefetch({ query: {} }); });
    await page.waitForTimeout(150);
    assert.equal(listRequests(stub).length, before, 'no list is asked for early once Home is shown');
    stub.addRecipe(detailFromSource({ id: 'late-1', path: 'late.cook', slug: 'late', created_at: '2026-11-01T10:00:00Z' }, '---\ntitle: Late Cake\n---\n\nMix @flour{200%g}.\n'));
    // Home shown again without leaving, as after a removal: the list on the server, not an answer kept from before
    await page.evaluate(async () => { (await import('/assets/js/core/router.js')).reload(); });
    await cardCount(page, 4);
    assert.ok((await page.locator('.recipe-card h2').allTextContents()).includes('Late Cake'), 'the list was asked for again');
  }));

test('start-up: where the visitor could read last time, the list is asked for while /api/me is on its way; nothing shows before it answers', () =>
  withPage({}, async ({ page, stub }) => {
    await cardCount(page, 3);
    assert.equal(await page.evaluate(() => localStorage.getItem('simmer-can-read')), 'true', 'remembered for the next start');
    let release;
    const gate = new Promise((r) => { release = r; });
    await page.route('**/api/me', async (route) => { await gate; await route.continue(); });
    const before = listRequests(stub).length;
    await page.reload({ waitUntil: 'domcontentloaded' });
    await page.waitForFunction(() => performance.getEntriesByType('resource').some((e) => e.name.includes('/api/recipes?')));
    assert.equal(listRequests(stub).length, before + 1, 'the list was asked for before /api/me answered');
    await page.waitForTimeout(200);
    assert.equal(await page.locator(cards).count(), 0, 'nothing is shown before the session is known');
    release();
    await cardCount(page, 3);
    assert.equal(listRequests(stub).length, before + 1, 'and not asked for again');
  }));

test('start-up: a private server asks for no list before the login; a remembered right that is gone shows the login, never the list', () =>
  withPage({ stub: { access: { preset: 'private' } }, allowHttp: [401] }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Log in', level: 1 }).waitFor();
    assert.equal(await page.evaluate(() => localStorage.getItem('simmer-can-read')), 'false');
    // what the page asked for (the stub's log leaves out what its gate refuses)
    const asked = [];
    page.on('request', (r) => { if (new URL(r.url()).pathname === '/api/recipes') asked.push(r.url()); });
    // a fresh start on the list's address (the login moved the address to #/login)
    const startOnList = async () => { await page.goto('about:blank'); await page.goto('/#/'); };
    await startOnList();
    await page.getByRole('heading', { name: 'Log in', level: 1 }).waitFor();
    await page.waitForTimeout(200);
    assert.equal(asked.length, 0, 'no list request from a visitor who could not read');
    // the browser remembers a right the visitor no longer has (the session ended): the early
    // request is refused by the server and the page shows the login
    await page.evaluate(() => localStorage.setItem('simmer-can-read', 'true'));
    await startOnList();
    await page.getByRole('heading', { name: 'Log in', level: 1 }).waitFor();
    await page.waitForTimeout(200);
    assert.equal(asked.length, 1, 'asked for early, and refused');
    assert.equal(await page.locator(cards).count(), 0, 'no recipe is shown');
    assert.equal(await page.evaluate(() => localStorage.getItem('simmer-can-read')), 'false', 'corrected for the next start');
  }));

// ---- even cards: a two-line title, one line of labels, ingredients for a missing description -----

/** A recipe with a very long title, no description, a category and five long tags. */
function addCrowded(stub) {
  stub.addRecipe(detailFromSource({ id: 'crowded-1', path: 'crowded.cook', slug: 'crowded', created_at: '2026-11-01T10:00:00Z' },
    '---\ntitle: A Very Long Title For A Sandwich That Goes On And On About Homemade Sausage And English Muffins And Much More Besides\n'
    + 'category: Breakfast & Brunch\ntags: [american-classics, freezer-friendly, make-ahead-meals, weeknight-dinners, vegetarian-option]\n---\n\n'
    + 'Mix @flour{500%g} with @Water{300%ml} and @salt{10%g}.\n\nAdd more @flour{} and some @yeast{5%g}.\n'));
}
const crowded = (page) => page.locator(cards, { hasText: 'A Very Long Title' });
const shownLabels = (card) => card.locator('.tags .tag').evaluateAll((els) => els.filter((e) => !e.hidden).map((e) => ({ text: e.textContent, top: Math.round(e.getBoundingClientRect().top) })));

test('a card cuts a long title to two lines, and says all of it on hover', () =>
  withPage({ viewport: { width: 1400, height: 900 } }, async ({ page, stub }) => {
    addCrowded(stub);
    await page.reload();
    await cardCount(page, 4);
    const h = crowded(page).locator('h2');
    const lines = await h.evaluate((e) => e.getBoundingClientRect().height / parseFloat(getComputedStyle(e).lineHeight));
    assert.ok(lines > 1.9 && lines < 2.1, `two lines, got ${lines}`);
    assert.match(await h.textContent(), /Much More Besides$/, 'the whole title is still in the page');
    assert.equal(await h.getAttribute('title'), null);
    await h.hover();
    assert.match(await h.getAttribute('title'), /^A Very Long Title.*Much More Besides$/);
    // a title that fits gets no tooltip
    const short = page.locator(cards, { hasText: 'Bread' }).locator('h2');
    await short.hover();
    assert.equal(await short.getAttribute('title'), null);
  }));

test('a card without a description names its first ingredients, each once', () =>
  withPage({}, async ({ page, stub }) => {
    addCrowded(stub);
    await page.reload();
    await cardCount(page, 4);
    assert.equal(await crowded(page).locator('.card-text').textContent(), 'Flour, Water, salt, yeast');
    // a description wins
    assert.match(await page.locator(cards, { hasText: 'Garlic Pasta' }).locator('.card-text').textContent(), /Quick weeknight pasta\./);
  }));

test('Cards: the labels keep to one line and "+N" counts the rest; List wraps them', () =>
  withPage({ viewport: { width: 1400, height: 900 } }, async ({ page, stub }) => {
    addCrowded(stub);
    await page.reload();
    await cardCount(page, 4);
    const card = crowded(page);
    const more = card.locator('.tag-more');
    await page.waitForFunction(() => /^\+[1-9]/.test(document.querySelector('.recipe-card[data-id="crowded-1"] .tag-more')?.textContent || ''));
    const fits = async () => {
      const shown = await shownLabels(card);
      assert.equal(shown[0].text, 'Breakfast & Brunch');
      assert.equal(new Set(shown.map((l) => l.top)).size, 1, 'one line');
      // a label that shares the line with others is whole
      if (shown.length > 1) assert.ok(await card.locator('.tags .tag').first().evaluate((e) => e.scrollWidth <= e.clientWidth), 'the category is not cut');
      const box = await card.locator('.tags').boundingBox();
      const last = await more.boundingBox();
      assert.ok(last.x + last.width <= box.x + box.width + 1, '"+N" is inside the card');
      // six labels in all: the category and five tags
      assert.equal(await more.locator('span').first().textContent(), `+${6 - shown.length}`);
      return shown.length;
    };
    const wide = await fits();
    assert.ok(wide < 4, 'not every label fits a card of a four-column grid');
    assert.match(await more.getAttribute('title'), /weeknight-dinners, vegetarian-option$/);
    // a card with few labels shows them all and has no "+N"
    const pasta = page.locator(cards, { hasText: 'Garlic Pasta' });
    assert.deepEqual((await shownLabels(pasta)).map((l) => l.text), ['Dinner', 'quick', 'vegetarian']);
    assert.equal(await pasta.locator('.tag-more').isVisible(), false);
    // a narrower window: fitted again
    await page.setViewportSize({ width: 1000, height: 900 });
    await page.waitForTimeout(300);
    await fits();
    // List: the category and three tags, wrapped as before, "+2" for the two tags never shown
    await page.getByRole('group', { name: 'Layout' }).getByRole('button', { name: 'List', exact: true }).click();
    assert.equal((await shownLabels(card)).length, 4);
    assert.equal(await more.locator('span').first().textContent(), '+2');
    await page.getByRole('group', { name: 'Layout' }).getByRole('button', { name: 'Cards', exact: true }).click();
    await fits();
  }));

// ---- more than one group: "Show more", the end of the list, Back -------------------------------
// 250 recipes "Many 001" … after Bread and Garlic Pasta and before Old Soup (the stub sorts by
// title): 253 in all, so three groups of 100.

/** `n` recipes `Many 001` … tagged `tag`. */
function addMany(stub, n, tag = 'bulk') {
  for (let i = 1; i <= n; i++) {
    const k = String(i).padStart(3, '0');
    stub.addRecipe(detailFromSource({ id: `many-${k}`, path: `many-${k}.cook`, slug: `many-${k}`, blob_sha: 'b' + k },
      `---\ntitle: Many ${k}\ntags: [${tag}]\n---\n\nStir @water{1%l}.\n`));
  }
}
const showMore = (page) => page.getByRole('button', { name: 'Show more' });
const status = (page) => page.locator('main .result-count');
const statusIs = (page, text) => page.waitForFunction((t) => document.querySelector('main .result-count')?.textContent === t, text);
/** The list requests that asked for a group after the first (`offset` given). */
const groupRequests = (stub) => listRequests(stub).filter((r) => r.query.offset != null);
/** Hold the list requests matching `pred` until the returned function is called. */
async function holdLists(page, pred) {
  let release;
  const gate = new Promise((r) => { release = r; });
  await page.route((u) => u.pathname === '/api/recipes' && pred(u.searchParams), async (route) => {
    await gate;
    try { await route.continue(); } catch { /* the page gave up on it */ }
  });
  return release;
}

test('more than 100 recipes: the first 100, "Showing 100 of …" and Show more', () =>
  withPage({}, async ({ page, stub }) => {
    addMany(stub, 250);
    await page.reload();
    await cardCount(page, 100);
    assert.equal(await status(page).textContent(), 'Showing 100 of 253 recipes');
    assert.equal(await showMore(page).isVisible(), true);
    assert.equal(await page.locator('.home-more.no-print').count(), 1, 'the row is not printed');
    // with a filter the words read the same way
    await page.goto('/#/?tags=bulk');
    await statusIs(page, 'Showing 100 of 250 recipes tagged bulk');
    await cardCount(page, 100);
    assert.deepEqual(groupRequests(stub), [], 'nothing past the first group is asked for before it is needed');
  }));

test('Show more appends the next group to the list; when everything is in the button goes and focus moves to the first new card', () =>
  withPage({}, async ({ page, stub }) => {
    addMany(stub, 250);
    await page.reload();
    await cardCount(page, 100);
    // the cards on screen are kept, not painted again
    await page.evaluate(() => { document.querySelector('.recipe-grid > li').dataset.mark = 'first'; });
    await showMore(page).click();
    await cardCount(page, 200);
    const first = groupRequests(stub)[0].query;
    assert.equal(first.offset, '100');
    assert.equal(first.limit, '100');
    assert.equal(await page.locator('.recipe-grid > li[data-mark="first"]').count(), 1, 'the first cards stay');
    assert.equal(await page.locator('ul.recipe-grid').count(), 1, 'one list');
    assert.equal(await page.locator('.recipe-grid > li').nth(100).locator('h2').textContent(), 'Many 099');
    assert.equal(await status(page).textContent(), 'Showing 200 of 253 recipes');
    assert.ok(await page.evaluate(() => document.activeElement.textContent === 'Show more'), 'focus stays on Show more');

    await page.keyboard.press('Enter');
    await cardCount(page, 253);
    assert.equal(await status(page).textContent(), '253 recipes');
    assert.equal(await showMore(page).isVisible(), false);
    assert.equal(await page.evaluate(() => document.activeElement.closest('li')?.dataset.title), 'Many 199', 'focus on the first card added');
    assert.equal(await page.locator('.recipe-grid > li').last().locator('h2').textContent(), 'Old Soup');
    assert.deepEqual(groupRequests(stub).map((r) => r.query.offset), ['100', '200']);
    // no card twice
    const ids = await page.locator('.recipe-grid > li').evaluateAll((lis) => lis.map((li) => li.dataset.id));
    assert.equal(new Set(ids).size, 253);
  }));

test('scrolling near the end of the list loads the next group, without the button', () =>
  withPage({}, async ({ page, stub }) => {
    addMany(stub, 250);
    await page.reload();
    await cardCount(page, 100);
    await page.evaluate(() => window.scrollTo(0, document.documentElement.scrollHeight));
    await cardCount(page, 200);
    await page.evaluate(() => window.scrollTo(0, document.documentElement.scrollHeight));
    await cardCount(page, 253);
    assert.equal(await status(page).textContent(), '253 recipes');
    assert.deepEqual(groupRequests(stub).map((r) => r.query.offset), ['100', '200']);
    assert.equal(await showMore(page).isVisible(), false);
    // a group already added never comes again
    await page.evaluate(() => window.scrollTo(0, 0));
    await page.evaluate(() => window.scrollTo(0, document.documentElement.scrollHeight));
    await page.waitForTimeout(150);
    assert.equal(groupRequests(stub).length, 2);
  }));

test('another search starts with the first group again; a group answer that arrives late is not added to it', () =>
  withPage({}, async ({ page, stub }) => {
    addMany(stub, 250);
    await page.reload();
    await cardCount(page, 100);
    await showMore(page).click();
    await cardCount(page, 200);
    // a filter: the first 100 of it, no offset (from the top: at the end of the list the next group
    // of the new list would be asked for at once)
    await page.evaluate(() => window.scrollTo(0, 0));
    await page.goto('/#/?tags=bulk');
    await statusIs(page, 'Showing 100 of 250 recipes tagged bulk');
    await cardCount(page, 100);
    const q = listRequests(stub).at(-1).query;
    assert.equal(q.tags || q.tag, 'bulk');
    assert.equal(q.offset, undefined);

    // the next group is held; a search meanwhile cancels it, and its answer is not added
    const release = await holdLists(page, (p) => p.get('offset') === '100');
    await showMore(page).click();
    await page.waitForFunction(() => document.querySelector('.home-more-btn')?.getAttribute('aria-busy') === 'true');
    await page.fill('#q', 'Many 25');
    await statusIs(page, '1 recipe tagged bulk for “Many 25”');
    await cardCount(page, 1);
    release();
    await page.waitForTimeout(200);
    assert.equal(await page.locator(cards).count(), 1);
    assert.equal(await page.locator(`${cards} h2`).textContent(), 'Many 250');
    assert.equal(await status(page).textContent(), '1 recipe tagged bulk for “Many 25”');
    assert.equal(await showMore(page).isVisible(), false);
  }));

test('Back from a recipe of the second group: the same recipes on screen, scrolled to where they were', () =>
  withPage({}, async ({ page, stub }) => {
    addMany(stub, 250);
    await page.reload();
    await cardCount(page, 100);
    await showMore(page).click();
    await cardCount(page, 200);
    const card150 = page.locator('.recipe-grid > li[data-title="Many 150"] .recipe-card');
    await card150.scrollIntoViewIfNeeded();
    await page.waitForTimeout(150); // the router notes the position after 80ms
    const y = await page.evaluate(() => window.scrollY);
    assert.ok(y > 2000, 'scrolled well down: ' + y);
    await card150.click();
    await page.getByRole('heading', { name: 'Many 150', level: 1 }).waitFor();
    const before = listRequests(stub).length;
    // the restore must not depend on how far the recipe page was scrolled
    await page.evaluate(() => window.scrollTo(0, document.documentElement.scrollHeight));
    await page.goBack();
    await cardCount(page, 200);
    await page.waitForFunction((y) => Math.abs(window.scrollY - y) < 2, y);
    const box = await card150.boundingBox();
    const vh = await page.evaluate(() => innerHeight);
    assert.ok(box && box.y >= 0 && box.y + box.height <= vh, 'the opened card is in view: ' + JSON.stringify(box));
    assert.equal(await status(page).textContent(), 'Showing 200 of 253 recipes');
    // the first group again (revalidated), then the rest in one request
    const again = listRequests(stub).slice(before);
    assert.deepEqual(again.map((r) => [r.query.limit, r.query.offset]), [['100', undefined], ['100', '100']]);
    assert.equal(await showMore(page).isVisible(), true);

    // again, with the list read too long ago to be painted at once (Home shows its skeleton, which
    // is shorter than the recipe page was scrolled), and slow answers: the router still restores
    // the position Home had, not the one the page jumped to while loading (core/router.js render)
    await card150.click();
    await page.getByRole('heading', { name: 'Many 150', level: 1 }).waitFor();
    await page.waitForTimeout(300);
    await page.evaluate(() => {
      const tall = document.createElement('div');
      tall.style.height = '5000px';
      document.querySelector('main').append(tall);
      window.scrollTo(0, 3000);
    });
    await page.waitForTimeout(150);
    assert.equal(await page.evaluate(() => window.scrollY), 3000);
    await page.clock.setFixedTime(Date.now() + 11 * 60_000);
    await page.route((u) => u.pathname === '/api/recipes', async (route) => {
      await new Promise((r) => setTimeout(r, 300));
      try { await route.continue(); } catch { /* the page gave up on it */ }
    });
    await page.goBack();
    await cardCount(page, 200);
    await page.waitForTimeout(400);
    assert.equal(await page.evaluate(() => window.scrollY), y);
  }));

test('select mode: the cards added have checkboxes, and Select all counts every recipe', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    const bar = page.getByRole('region', { name: 'Selected recipes' });
    addMany(stub, 250);
    await page.reload();
    await cardCount(page, 100);
    await page.getByRole('button', { name: 'Select recipes', exact: true }).click();
    await bar.waitFor();
    await showMore(page).click();
    await cardCount(page, 200);
    assert.equal(await page.getByRole('checkbox').count(), 200, 'a checkbox on every card added');
    assert.equal(await page.locator('.recipe-card[href]').count(), 0, 'no card added is a link');
    // a click on a card added ticks it
    await page.locator('.recipe-card', { hasText: 'Many 150' }).click();
    assert.equal(await page.getByRole('checkbox', { name: 'Many 150' }).isChecked(), true);
    await bar.getByRole('button', { name: 'Select all 253' }).click();
    await bar.getByText('253 recipes selected').waitFor();
    assert.equal(await page.locator('li.is-selected').count(), 200);
    // the last group comes in chosen; focus goes to its first checkbox
    await showMore(page).click();
    await cardCount(page, 253);
    assert.equal(await page.locator('li.is-selected').count(), 253);
    assert.equal(await page.getByRole('checkbox').count(), 253);
    assert.ok(await page.evaluate(() => document.activeElement.type === 'checkbox' && document.activeElement.closest('li').dataset.title === 'Many 199'), 'focus on the first checkbox added');
  }));

test('a group that fails says so under the list; Show more asks again', () =>
  withPage({ allowHttp: [503] }, async ({ page, stub }) => {
    addMany(stub, 250);
    await page.reload();
    await cardCount(page, 100);
    let fail = 1;
    await page.route((u) => u.pathname === '/api/recipes' && u.searchParams.get('offset') === '100', (route) => {
      if (fail-- > 0) return route.fulfill({ status: 503, contentType: 'application/json', body: JSON.stringify({ error: { code: 'unavailable', message: 'database unavailable' } }) });
      return route.continue();
    });
    await showMore(page).click();
    const msg = page.locator('.home-more-msg');
    await msg.filter({ hasText: 'More recipes could not be loaded.' }).waitFor();
    assert.equal(await page.locator(cards).count(), 100, 'the list stays');
    assert.equal(await page.locator('.banner').count(), 0, 'no error banner in place of the list');
    assert.equal(await showMore(page).isEnabled(), true);
    assert.ok(await page.evaluate(() => document.activeElement.textContent === 'Show more'), 'focus stays on Show more');
    // scrolling does not ask again after a failure; the button does
    await page.evaluate(() => window.scrollTo(0, document.documentElement.scrollHeight));
    await page.waitForTimeout(150);
    assert.equal(await page.locator(cards).count(), 100);
    await showMore(page).click();
    await cardCount(page, 200);
    assert.equal(await msg.textContent(), '');
    assert.equal(await status(page).textContent(), 'Showing 200 of 253 recipes');
  }));
