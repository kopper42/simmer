'use strict';
// The meal plan (docs/MEAL_PLAN.md sections 2 and 14, views/meal-plan.js and views/meal-plan-add.js):
// the entry in the top bar and the menu; one row of seven days at a desktop width and the running
// list at a tablet and a phone width; where the page opens and the five stepping controls with each
// first day of the week; the shelf ("Sometime"); adding from the picker and from the recipe page;
// moving (dialog and dragging, to and from the shelf) with Undo; ticks ("Cooked", "Eaten", "Cooked
// today"); removing (the × and the menu) with Undo; both ways of shifting, with the question about
// a free day and Undo; servings, leftovers, notes, a deleted recipe, a change made by someone else,
// the switch and the rights, and the Settings section. Against the stub of
// tests/ui/lib/stub-meal-plan.cjs; the clock is fixed on Wednesday 16 December 2026.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { PLAN_ON } = require('./lib/stub-meal-plan.cjs');
after(closeBrowser);

const NOW = '2026-12-16T12:00:00';
const D = (n) => `2026-12-${String(n).padStart(2, '0')}`;
const J = (n) => `2027-01-${String(n).padStart(2, '0')}`;
// yesterday (Tue 15) holds only ticked leftovers, so #/plan opens on today: Wed 16 to Tue 22
const SEED = { entries: [
  { id: 'm0', day: D(9), recipe: 'lemon-rice', servings: 4 },
  { id: 'l0', day: D(14), leftover_of: 'm0' },
  { id: 'm1', day: D(14), recipe: 'winter-stew', servings: 5 },
  { id: 'l1', day: D(15), leftover_of: 'm1', done: true },
  { id: 'm2', day: D(16), recipe: 'shakshuka' },
  { id: 'm3', day: D(17), recipe: 'tomato-soup' },
  { id: 'n1', day: D(18), note: 'Eating out' },
  { id: 'm4', day: D(19), recipe: 'pancakes', servings: 6 },
  { id: 'm5', day: D(19), recipe: 'garlic-pasta', servings: 2 },
  { id: 'm6', day: D(20), recipe_id: 'gone-1', recipe_title: 'Shepherd’s Pie' },
  { id: 'm7', day: D(22), recipe: 'green-salad' },
  { id: 'n2', day: D(27), note: 'Leftover party' },
  // the shelf
  { id: 's1', day: null, recipe: 'lemon-rice', servings: 4 },
  { id: 's2', day: null, recipe: 'green-salad' },
] };
const STUB = { pictures: true, mealPlan: PLAN_ON, mealPlanSeed: SEED };
const DESKTOP = { width: 1280, height: 900 };
const TABLET = { width: 768, height: 1000 };
const PHONE = { width: 360, height: 800 };
// Winter Stew's picture fails to load on purpose (stub-server.cjs): the 404 is expected
const opts = (more = {}) => ({ hash: '#/plan', login: 'alice', fixedTime: NOW, viewport: DESKTOP, ...more, stub: { ...STUB, ...(more.stub || {}) }, allowHttp: [404, ...(more.allowHttp || [])] });
/** The plan from Monday 14 (Mon 14 to Sun 20): the meals of Monday and their leftovers are on screen. */
const MON = '#/plan/2026-12-14';

const card = (page, id) => page.locator(`.plan-card[data-entry-id="${id}"]`);
const day = (page, d) => page.locator(`.plan-day[data-day="${d}"]`);
const shelf = (page) => page.locator('.plan-shelf');
const idsOf = (page, d) => day(page, d).locator('.plan-card').evaluateAll((all) => all.map((x) => x.dataset.entryId));
const shelfIds = (page) => shelf(page).locator('.plan-card').evaluateAll((all) => all.map((x) => x.dataset.entryId));
const toast = (page, text) => page.locator('#toasts .toast', { hasText: text });
const writes = (stub, re = /^\/api\/meal-plan/) => stub.log.filter((r) => r.method !== 'GET' && re.test(r.path));
const lastWrite = (stub) => writes(stub).at(-1);
const reads = (stub) => stub.log.filter((r) => r.method === 'GET' && r.path === '/api/meal-plan');
const settle = (page) => page.waitForTimeout(150);
const shown = (page) => page.locator('.plan-day').evaluateAll((all) => all.map((x) => x.dataset.day));
const lead = (page) => page.locator('.plan-head .page-head .lead').textContent();
const days = (from, n) => Array.from({ length: n }, (_, i) => { const d = new Date(Date.UTC(2026, 11, from + i)); return d.toISOString().slice(0, 10); });
/** Drag a card onto a day, just below its last card (the end of the day). */
async function dragToDay(page, id, d) {
  const y = await day(page, d).evaluate((sec) => {
    const cards = [...sec.querySelectorAll('.plan-card')];
    const top = sec.getBoundingClientRect().top;
    return cards.length ? cards.at(-1).getBoundingClientRect().bottom - top + 6 : 40;
  });
  await card(page, id).dragTo(day(page, d), { targetPosition: { x: 40, y } });
}
/** Drag a card onto the shelf, right of its last card (the end of the shelf). */
async function dragToShelf(page, id) {
  const pos = await shelf(page).evaluate((sec) => {
    const cards = [...sec.querySelectorAll('.plan-card')];
    const b = sec.getBoundingClientRect();
    if (!cards.length) return { x: 60, y: 40 };
    const r = cards.at(-1).getBoundingClientRect();
    return { x: r.right - b.left + 12, y: r.top - b.top + r.height / 2 };
  });
  await card(page, id).dragTo(shelf(page), { targetPosition: pos });
}
async function ready(page) {
  await page.locator('.plan-week').waitFor();
  await page.getByRole('heading', { name: 'Meal plan', level: 1 }).waitFor();
}
async function cardMenu(page, id) {
  await card(page, id).locator('.plan-card-more').click();
  return page.getByRole('menu');
}
const menuItems = (page) => page.getByRole('menu').getByRole('menuitem').evaluateAll((all) => all.map((x) => x.textContent.trim()));
const revision = (stub, id) => stub.planState().entries.get(id).revision;
const entryDay = (stub, id) => stub.planState().entries.get(id).day;

// ---- where it shows ------------------------------------------------------------------------------

test('meal plan: off by default: no icon, no menu item, no recipe menu item; the route says it is switched off', () =>
  withPage({ hash: '#/', login: 'alice', stub: { pictures: true }, allowHttp: [404] }, async ({ page }) => {
    await page.locator('.recipe-grid, .empty-state').first().waitFor();
    assert.equal(await page.locator('.topbar .plan-link').isVisible(), false);
    await page.getByRole('button', { name: 'Menu, logged in as alice' }).click();
    assert.equal(await page.getByRole('menuitem', { name: 'Meal plan' }).count(), 0);
    await page.keyboard.press('Escape');
    await page.evaluate(() => { location.hash = '#/r/soup-1'; });
    await page.getByRole('button', { name: 'More' }).first().click();
    assert.equal(await page.getByRole('menuitem', { name: 'Add to meal plan' }).count(), 0);
    await page.keyboard.press('Escape');
    for (const hash of ['#/plan', '#/plan/2026-12-14']) {
      await page.evaluate((h) => { location.hash = h; }, hash);
      await page.getByRole('heading', { name: 'Not available', level: 1 }).waitFor();
      assert.match(await page.locator('.not-allowed').textContent(), /meal plan is switched off on this server/);
    }
  }));

test('meal plan: on, a calendar icon left of the cart from 600px and "Meal plan" above "Shopping list" in the menu', () =>
  withPage(opts({ hash: '#/', stub: { shopping: { enabled: true } } }), async ({ page }) => {
    const bar = page.locator('.topbar .plan-link');
    await bar.waitFor();
    assert.equal(await bar.getAttribute('href'), '#/plan');
    assert.equal(await bar.getAttribute('aria-label') || await bar.getAttribute('title'), 'Meal plan');
    assert.equal(await bar.locator('svg').getAttribute('data-icon'), 'calendar');
    assert.ok((await bar.boundingBox()).width <= 44, 'icon only');
    const order = await page.locator('.topbar .plan-link, .topbar .shop-link').evaluateAll((all) => all.map((x) => x.classList.contains('plan-link') ? 'plan' : 'shop'));
    assert.deepEqual(order, ['plan', 'shop']);
    await page.getByRole('button', { name: 'Menu, logged in as alice' }).click();
    const items = await menuItems(page);
    const i = items.indexOf('Meal plan');
    assert.ok(i >= 0, JSON.stringify(items));
    assert.match(items[i + 1], /^Shopping list/);
    await page.getByRole('menuitem', { name: 'Meal plan' }).click();
    await ready(page);
    assert.equal(await page.title(), 'Meal plan · Simmer');
  }).then(() => withPage(opts({ hash: '#/', viewport: PHONE }), async ({ page }) => {
    await page.locator('.recipe-grid, .empty-state').first().waitFor();
    assert.equal(await page.locator('.topbar .plan-link').isVisible(), false, 'on a phone the menu has it');
    await page.getByRole('button', { name: 'Menu, logged in as alice' }).click();
    assert.equal(await page.getByRole('menuitem', { name: 'Meal plan' }).getAttribute('href'), '#/plan');
  })));

test('meal plan: no right to see it: not available; no right to change it: no Add, ticks, ×, menus or shift, the ticks still shown', () =>
  withPage(opts({ stub: { access: { levels: { meal_plan_read: 'admin', meal_plan_write: 'admin' } } } }), async ({ page }) => {
    await page.getByRole('heading', { name: 'Not available', level: 1 }).waitFor();
    assert.equal(await page.locator('.topbar .plan-link').isVisible(), false);
  }).then(() => withPage(opts({ hash: MON, stub: { access: { levels: { meal_plan_write: 'admin' } } } }), async ({ page }) => {
    await ready(page);
    assert.equal(await card(page, 'm1').isVisible(), true);
    assert.equal(await page.locator('.plan-add, .plan-add-head, .plan-shelf-add-head, .plan-card-more, .plan-card-x, button.plan-tick, .plan-more').count(), 0);
    assert.equal(await card(page, 'm1').getAttribute('draggable'), null);
    // the shelf holds meals, so it is shown; the ticked leftovers look ticked
    assert.deepEqual(await shelfIds(page), ['s1', 's2']);
    assert.match(await card(page, 'l1').getAttribute('class'), /is-done/);
    assert.equal(await card(page, 'l1').locator('.plan-tick.is-static').count(), 1);
    assert.match(await card(page, 'l1').locator('a').getAttribute('aria-label'), /, eaten$/);
    await page.evaluate(() => { location.hash = '#/r/stew-1'; });
    await page.getByRole('button', { name: 'More' }).first().click();
    assert.equal(await page.getByRole('menuitem', { name: 'Add to meal plan' }).count(), 0);
  })).then(() => withPage(opts({ stub: { access: { levels: { meal_plan_write: 'admin' } }, mealPlanSeed: { entries: [{ id: 'x', day: D(16), recipe: 'shakshuka' }] } } }), async ({ page }) => {
    await ready(page);
    assert.equal(await shelf(page).count(), 0, 'an empty shelf is not shown to someone who cannot fill it');
  })));

// ---- the row of seven days ------------------------------------------------------------------------

test('one row at 1280px: seven days from the opening day under the shelf, today marked, the counts in the head, a card of every kind', () =>
  withPage(opts(), async ({ page }) => {
    await ready(page);
    assert.equal(await lead(page), 'Wed 16 – Tue 22 December · 6 recipes, 2 on the shelf');
    assert.deepEqual(await shown(page), days(16, 7));
    const boxes = await page.locator('.plan-day').evaluateAll((all) => all.map((x) => { const b = x.getBoundingClientRect(); return { top: Math.round(b.top), left: Math.round(b.left) }; }));
    assert.equal(new Set(boxes.map((b) => b.top)).size, 1, 'one row');
    assert.ok(boxes.every((b, i) => i === 0 || b.left > boxes[i - 1].left), 'left to right');
    assert.ok((await page.locator('.plan-page').boundingBox()).width > 1100, 'the page is wider than the others');
    // every tick sits in its card's corner, as far from the top as from the side
    const gaps = await page.locator('.plan-card > .plan-tick').evaluateAll((all) => all.map((t) => { const c = t.parentElement.getBoundingClientRect(), b = t.getBoundingClientRect(); return [Math.round(b.top - c.top), Math.round(c.right - b.right)]; }));
    assert.ok(gaps.length > 3 && gaps.every(([top, side]) => top === side), `the ticks' distances from top and side: ${JSON.stringify(gaps)}`);
    // the shelf: above the days, a heading of its own, its cards in a row, its Add
    const s = await shelf(page).boundingBox();
    assert.ok(s.y + s.height <= boxes[0].top, 'the shelf is above the days');
    assert.deepEqual(await page.getByRole('heading', { level: 2 }).allTextContents(), ['Sometime', 'Wed 16Today', 'Thu 17', 'Fri 18', 'Sat 19', 'Sun 20', 'Mon 21', 'Tue 22']);
    assert.equal(await shelf(page).getByRole('heading', { level: 2 }).textContent(), 'Sometime');
    assert.match(await shelf(page).textContent(), /Meals without a day/);
    assert.deepEqual(await shelfIds(page), ['s1', 's2']);
    const [a, b] = [await card(page, 's1').boundingBox(), await card(page, 's2').boundingBox()];
    assert.equal(Math.round(a.y), Math.round(b.y), 'the shelf is a row');
    assert.match(await card(page, 's1').textContent(), /Lemon Rice\s*4 servings/);
    assert.equal(await page.getByRole('button', { name: 'Add to the shelf' }).locator('visible=true').count(), 1);
    // today
    assert.match(await day(page, D(16)).getAttribute('class'), /is-today/);
    assert.equal(await day(page, D(16)).locator('.plan-today').textContent(), 'Today');
    assert.equal(await page.getByRole('link', { name: 'Today' }).getAttribute('aria-current'), 'date');
    // the cards
    assert.match(await card(page, 'm2').textContent(), /Shakshuka/);
    assert.match(await card(page, 'n1').textContent(), /Note\s*Eating out/);
    assert.match(await card(page, 'm6').textContent(), /Shepherd’s Pie\s*This recipe was deleted/);
    assert.equal(await card(page, 'm6').locator('a').count(), 0, 'a deleted recipe is not a link');
    assert.deepEqual(await idsOf(page, D(19)), ['m4', 'm5']);
    assert.equal(await page.getByRole('button', { name: 'Add to Thursday 17' }).count(), 1);
    // every recipe and leftovers card has a round tick, a note none; the × waits for the pointer
    assert.equal(await card(page, 'm2').getByRole('button', { name: 'Cooked: Shakshuka' }).getAttribute('aria-pressed'), 'false');
    assert.equal(await card(page, 's1').getByRole('button', { name: 'Cooked today: Lemon Rice' }).getAttribute('aria-pressed'), null);
    assert.equal(await card(page, 'n1').locator('.plan-tick').count(), 0);
    assert.equal(await card(page, 'm3').locator('.plan-card-x').evaluate((x) => getComputedStyle(x).opacity), '0');
    // leftovers whose meal is outside the row name its day with the month
    await page.getByRole('link', { name: 'Previous day' }).click();
    await page.waitForFunction(() => document.querySelector('.plan-day')?.dataset.day === '2026-12-15');
    assert.match(await card(page, 'l1').textContent(), /from Mon 14 December/);
    assert.match(await card(page, 'l1').getAttribute('class'), /is-done/);
    assert.equal(await card(page, 'l1').getByRole('button', { name: 'Eaten: leftovers of Winter Stew' }).getAttribute('aria-pressed'), 'true');
    assert.match(await day(page, D(15)).getAttribute('class'), /is-past/);
    await page.getByRole('link', { name: 'Previous day' }).click();
    await page.waitForFunction(() => document.querySelector('.plan-day')?.dataset.day === '2026-12-14');
    assert.match(await card(page, 'l1').textContent(), /from Mon(?! 14)/);
    assert.match(await card(page, 'l0').textContent(), /from Wed 9 December/);
  }));

test('where #/plan opens: on yesterday while it holds an unticked recipe or leftovers, from one read; a tick there does not move the row', () =>
  withPage(opts({ stub: { mealPlanSeed: { entries: [
    { id: 'y1', day: D(15), recipe: 'tomato-soup' },
    { id: 'y2', day: D(15), recipe: 'shakshuka', done: true },
    { id: 't1', day: D(16), recipe: 'pancakes' },
  ] } } }), async ({ page, stub }) => {
    await ready(page);
    assert.deepEqual(await shown(page), days(15, 7));
    assert.equal(await lead(page), 'Tue 15 – Mon 21 December · 3 recipes');
    // one read, from yesterday, holding the seven days from today and the fourteen after them
    assert.equal(reads(stub).length, 1);
    assert.deepEqual(reads(stub)[0].query, { from: D(15), to: J(5) });
    // nothing points at the unticked meal
    assert.equal(await page.locator('.plan-msg').textContent(), '');
    assert.equal(await page.locator('#toasts .toast').count(), 0);
    assert.equal(await page.getByRole('link', { name: 'Today' }).getAttribute('aria-current'), null);
    // ticking yesterday's last meal leaves the row where it is
    await card(page, 'y1').getByRole('button', { name: 'Cooked: Tomato Soup' }).click();
    await waitForRequests(stub, 'PATCH', '/api/meal-plan/entries/y1');
    assert.deepEqual(lastWrite(stub).body, { done: true, expected_revision: 1 });
    await card(page, 'y1').and(page.locator('.is-done')).waitFor();
    assert.deepEqual(await shown(page), days(15, 7));
    // Today puts today first
    await page.getByRole('link', { name: 'Today' }).click();
    await page.waitForFunction(() => document.querySelector('.plan-day')?.dataset.day === '2026-12-16');
    assert.equal(await page.evaluate(() => location.hash), '#/plan/2026-12-16');
    assert.equal(await page.getByRole('link', { name: 'Today' }).getAttribute('aria-current'), 'date');
    // and #/plan now opens on today, since yesterday holds nothing that is not ticked
    await page.evaluate(() => { location.hash = '#/plan'; });
    await page.waitForFunction(() => location.hash === '#/plan');
    await settle(page);
    assert.equal((await shown(page))[0], D(16));
  }).then(() => withPage(opts({ stub: { mealPlanSeed: { entries: [{ id: 'y', day: D(15), note: 'Dinner at Anna’s' }] } } }), async ({ page }) => {
    // a note yesterday (and nothing else there) does not hold the page back
    await ready(page);
    assert.equal((await shown(page))[0], D(16));
  })).then(() => withPage(opts({ stub: { mealPlanSeed: { entries: [{ id: 'mm', day: D(14), recipe: 'winter-stew' }, { id: 'll', day: D(15), leftover_of: 'mm' }] } } }), async ({ page }) => {
    // unticked leftovers yesterday do
    await ready(page);
    assert.equal((await shown(page))[0], D(15));
  })));

test('the five controls: a day back and on, and the weeks to the first day of the week (Monday, Sunday, Saturday)', async () => {
  const step = async (page, name, first) => {
    await page.getByRole('link', { name, exact: true }).click();
    await page.waitForFunction((d) => document.querySelector('.plan-day')?.dataset.day === d, first);
    assert.equal(await page.evaluate(() => location.hash), `#/plan/${first}`);
    assert.equal((await shown(page)).length, 7);
  };
  await withPage(opts(), async ({ page }) => {
    await ready(page);
    const names = await page.locator('.plan-nav a').evaluateAll((all) => all.map((x) => x.getAttribute('aria-label') || x.textContent));
    assert.deepEqual(names, ['Previous week', 'Previous day', 'Today', 'Next day', 'Next week']);
    await step(page, 'Next day', D(17));          // Thursday
    assert.equal(await lead(page), 'Thu 17 – Wed 23 December · 5 recipes, 2 on the shelf');
    await step(page, 'Previous week', D(14));     // from a Thursday: the Monday of that week
    await step(page, 'Previous week', D(7));      // from a Monday: the Monday before
    await step(page, 'Previous day', D(6));
    await step(page, 'Next week', D(7));          // from a Sunday: the next Monday
    await step(page, 'Next week', D(14));
    await step(page, 'Next week', D(21));
    assert.equal(await lead(page), 'Mon 21 – Sun 27 December · 1 recipe, 2 on the shelf');
    await step(page, 'Today', D(16));
    // the focus stays on the control used
    assert.equal(await page.evaluate(() => document.activeElement.textContent), 'Today');
  });
  await withPage(opts({ stub: { mealPlan: { enabled: true, week_start: 'sunday' } } }), async ({ page }) => {
    await ready(page);
    await step(page, 'Next week', D(20));
    await step(page, 'Previous week', D(13));
    await step(page, 'Previous week', D(6));
  });
  await withPage(opts({ stub: { mealPlan: { enabled: true, week_start: 'saturday' } } }), async ({ page }) => {
    await ready(page);
    await step(page, 'Next week', D(19));
    await step(page, 'Previous day', D(18));
    await step(page, 'Previous week', D(12));
  });
});

test('at 768px and 360px: one list from the opening day, Earlier and Later in pieces of seven days, Today, no dragging; the shelf scrolls sideways on a phone', () =>
  withPage(opts({ viewport: TABLET }), async ({ page }) => {
    await ready(page);
    const lefts = await page.locator('.plan-day:visible').evaluateAll((all) => all.map((x) => Math.round(x.getBoundingClientRect().left)));
    assert.equal(new Set(lefts).size, 1, 'one column of days');
    assert.deepEqual(await shown(page), days(16, 7));
    // of the five controls only Today stays
    const nav = await page.locator('.plan-nav a:visible').allTextContents();
    assert.deepEqual(nav, ['Today']);
    assert.equal(await page.getByRole('button', { name: 'Earlier' }).isVisible(), true);
    assert.equal(await page.getByRole('button', { name: 'Later' }).isVisible(), true);
    assert.deepEqual(await shelfIds(page), ['s1', 's2']);
  }).then(() => withPage(opts({ viewport: PHONE, stub: { mealPlanSeed: { entries: [...SEED.entries,
    ...['pancakes', 'shakshuka', 'tomato-soup', 'garlic-pasta'].map((r, i) => ({ id: `s${3 + i}`, day: null, recipe: r }))] } } }), async ({ page, stub }) => {
    await ready(page);
    assert.deepEqual(await shown(page), days(16, 7));
    const visible = await page.locator('.plan-day:visible').evaluateAll((all) => all.map((x) => [Math.round(x.getBoundingClientRect().left), Math.round(x.getBoundingClientRect().top)]));
    assert.equal(new Set(visible.map((x) => x[0])).size, 1, 'one column of days');
    assert.ok(visible.every((x, i) => i === 0 || x[1] > visible[i - 1][1]), 'one under the other');
    // the day's Add is an icon in its head
    const add = page.getByRole('button', { name: 'Add to Thursday 17' });
    assert.ok((await add.boundingBox()).width <= 48);
    assert.equal(await page.locator('.plan-card[draggable="true"]').count(), 0, 'no dragging on a phone');
    // the shelf scrolls sideways; the page does not
    const row = await shelf(page).locator('.plan-shelf-cards').evaluate((x) => ({ sw: x.scrollWidth, cw: x.clientWidth, ox: getComputedStyle(x).overflowX }));
    assert.ok(row.sw > row.cw && row.ox === 'auto', JSON.stringify(row));
    assert.equal(await shelf(page).getByRole('button', { name: 'Add to the shelf' }).locator('visible=true').count(), 1);
    const wide = await page.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth);
    assert.equal(wide, false, 'nothing wider than the screen');
    // Later: the next seven days, read as a piece of seven
    const n = reads(stub).length;
    await page.getByRole('button', { name: 'Later' }).click();
    await page.waitForFunction(() => document.querySelectorAll('.plan-day').length === 14);
    assert.deepEqual(await shown(page), days(16, 14));
    assert.equal(await page.evaluate(() => document.activeElement.textContent), 'Later', 'the focus stays on Later');
    // Earlier: the seven before
    await page.getByRole('button', { name: 'Earlier' }).click();
    await page.waitForFunction(() => document.querySelectorAll('.plan-day').length === 21);
    assert.deepEqual(await shown(page), days(9, 21));
    const pieces = reads(stub).slice(n);
    assert.ok(pieces.length >= 1, 'a read for a piece');
    assert.deepEqual(pieces.at(-1).query, { from: D(9), to: D(15) });
    // the head still counts the opening day and the six after it
    assert.equal(await lead(page), 'Wed 16 – Tue 22 December · 6 recipes, 6 on the shelf');
    // at most 91 days: past that, Later lets go of the oldest piece; no read takes more than 92 days
    for (let i = 0; i < 12; i += 1) {
      const before = (await shown(page)).at(-1);
      await page.getByRole('button', { name: 'Later' }).click();
      await page.waitForFunction((b) => [...document.querySelectorAll('.plan-day')].at(-1).dataset.day > b, before);
    }
    const list = await shown(page);
    assert.equal(list.length, 91);
    assert.equal(list[0], D(23));
    for (const r of reads(stub)) {
      const n2 = (Date.parse(r.query.to) - Date.parse(r.query.from)) / 86400000 + 1;
      assert.ok(n2 <= 92, `a read of ${n2} days`);
    }
    // a change by someone else reads what is held again, in one request
    stub.planEdit((s, { add: a }) => a({ id: 'far', day: list.at(-1), recipe: 'green-salad' }));
    await card(page, 'far').waitFor({ timeout: 8000 });
    // Today starts the list again at today
    await page.getByRole('link', { name: 'Today' }).click();
    await page.waitForFunction(() => document.querySelectorAll('.plan-day').length === 7);
    assert.deepEqual(await shown(page), days(16, 7));
  })));

// ---- menus ------------------------------------------------------------------------------------------

test('a card\'s menu has what fits its kind: on a day, on the shelf, ticked, leftovers, a note, a deleted recipe (14.3)', () =>
  withPage(opts({ hash: MON, stub: { mealPlanSeed: { entries: [
    { id: 'm1', day: D(14), recipe: 'winter-stew', servings: 5 },
    { id: 'l1', day: D(15), leftover_of: 'm1' },
    { id: 'md', day: D(16), recipe: 'shakshuka', done: true },
    { id: 'ld', day: D(16), leftover_of: 'm1', done: true },
    { id: 'n1', day: D(18), note: 'Eating out' },
    { id: 'm6', day: D(20), recipe_id: 'gone-1', recipe_title: 'Shepherd’s Pie' },
    { id: 's1', day: null, recipe: 'lemon-rice', servings: 4 },
    { id: 's3', day: null, recipe_id: 'gone-2', recipe_title: 'Old Pie' },
  ] } } }), async ({ page }) => {
    await ready(page);
    const expect = {
      m1: ['Open recipe', 'Cook', 'Change servings…', 'Cooked', 'Move…', 'To the shelf', 'Shift from here', 'Leftovers on another day…', 'Remove'],
      md: ['Open recipe', 'Cook', 'Change servings…', 'Not cooked', 'Move…', 'To the shelf', 'Leftovers on another day…', 'Remove'],
      l1: ['Open recipe', 'Eaten', 'Move…', 'Shift from here', 'Remove'],
      ld: ['Open recipe', 'Not eaten', 'Move…', 'Remove'],
      n1: ['Edit note…', 'Move…', 'Remove'],
      m6: ['Cooked', 'Move…', 'Shift from here', 'Remove'],
      s1: ['Open recipe', 'Cook', 'Change servings…', 'Cooked today', 'Move…', 'Remove'],
      s3: ['Move…', 'Remove'],
    };
    const names = { m1: 'Actions for Winter Stew', md: 'Actions for Shakshuka', l1: 'Actions for leftovers of Winter Stew', ld: 'Actions for leftovers of Winter Stew',
      n1: 'Actions for the note Eating out', m6: 'Actions for Shepherd’s Pie', s1: 'Actions for Lemon Rice', s3: 'Actions for Old Pie' };
    for (const [id, items] of Object.entries(expect)) {
      assert.equal(await card(page, id).locator('.plan-card-more').getAttribute('aria-label'), names[id]);
      await cardMenu(page, id);
      assert.deepEqual(await menuItems(page), items, id);
      await page.keyboard.press('Escape');
    }
    // the deleted recipe on the shelf has no tick; on a day it has one
    assert.equal(await card(page, 's3').locator('.plan-tick').count(), 0);
    assert.equal(await card(page, 'm6').getByRole('button', { name: 'Cooked: Shepherd’s Pie' }).count(), 1);
    // the page's own menu
    await page.getByRole('button', { name: 'More', exact: true }).click();
    assert.deepEqual(await menuItems(page), ['Shift uncooked meals a day', 'Suggest meals for free days…']);
  }));

test('a card\'s menu is all on screen and on top at every width: nothing of it is cut off or covered', () =>
  withPage(opts({ hash: MON }), async ({ page }) => {
    for (const viewport of [DESKTOP, TABLET, PHONE]) {
      await page.setViewportSize(viewport);
      await page.reload();
      await ready(page);
      // Monday (the first column), a day with two cards, Sunday (the last column), and both shelf cards
      for (const id of ['m1', 'm4', 'm6', 's1', 's2']) {
        await card(page, id).scrollIntoViewIfNeeded();
        await cardMenu(page, id);
        const bad = await page.getByRole('menu').evaluate((menu) => {
          const out = [];
          const m = menu.getBoundingClientRect();
          if (m.left < 0 || m.right > innerWidth) out.push(`menu from ${m.left} to ${m.right} of ${innerWidth}`);
          for (const item of menu.querySelectorAll('[role=menuitem]')) {
            item.scrollIntoView({ block: 'nearest' });
            const r = item.getBoundingClientRect();
            for (const x of [r.left + 4, r.right - 4]) {
              const hit = document.elementFromPoint(x, r.top + r.height / 2);
              if (!hit || !item.contains(hit)) out.push(`${item.textContent.trim()} at ${Math.round(x)}: ${hit ? hit.className : 'nothing'}`);
            }
          }
          return out;
        });
        assert.deepEqual(bad, [], `${id} at ${viewport.width}px`);
        if (viewport === DESKTOP && id.startsWith('m')) {
          // the side it opens to: right of its button in the first four columns, else left
          const [m, b] = [await page.getByRole('menu').boundingBox(), await card(page, id).locator('.plan-card-more').boundingBox()];
          const right = id === 'm1';
          assert.ok(right ? m.x >= b.x - 4 : m.x + m.width <= b.x + b.width + 4, `${id} opens to the ${right ? 'right' : 'left'}`);
        }
        await page.keyboard.press('Escape');
      }
    }
  }));

test('a card opens the recipe as written, with a note of the planned servings that opens the Scale sheet at them', () =>
  withPage(opts({ hash: MON }), async ({ page }) => {
    await ready(page);
    await card(page, 'm1').locator('a.plan-card-link').click();
    await page.getByRole('heading', { name: 'Winter Stew', level: 1 }).waitFor();
    const saved = JSON.parse(await page.evaluate(() => sessionStorage.getItem('simmer-scale:stew-1')));
    assert.equal(saved.kind, 'servings');
    assert.equal(saved.servings, 5);
    // the page shows the recipe as written and says what the plan asks for; the note is read once
    const note = page.locator('.recipe-status .banner', { hasText: 'Planned for 5' });
    await note.waitFor();
    assert.equal(await page.evaluate(() => sessionStorage.getItem('simmer-planned:stew-1')), null);
    await note.getByRole('button', { name: 'Scale to 5' }).click();
    const sheet = page.getByRole('dialog', { name: 'Scale' });
    await sheet.waitFor();
    assert.equal(await sheet.getByRole('spinbutton').first().inputValue(), '5');
    await page.keyboard.press('Escape');
    // a card whose servings are the recipe's own leaves no note
    await page.evaluate(() => { location.hash = '#/plan'; });
    await ready(page);
    await card(page, 'm2').locator('a.plan-card-link').click();
    await page.getByRole('heading', { name: 'Shakshuka', level: 1 }).waitFor();
    assert.equal(await page.locator('.recipe-status .banner').count(), 0);
  }));

test('"Build shopping list" asks for the seven days on screen, from today when today is among them', () =>
  withPage(opts({ stub: { shopping: { enabled: true }, mealPlanSeed: { entries: [...SEED.entries, { id: 'y', day: D(15), recipe: 'tomato-soup' }] } } }), async ({ page, stub }) => {
    const previews = () => stub.log.filter((r) => r.method === 'POST' && /\/preview$/.test(r.path));
    const build = async (n) => {
      await page.getByRole('button', { name: 'Build shopping list' }).click();
      const dlg = page.getByRole('dialog', { name: 'Shopping list from the plan' });
      await dlg.waitFor();
      for (let i = 0; i < 200 && previews().length < n; i += 1) await page.waitForTimeout(20);
      assert.equal(previews().length, n);
      await page.keyboard.press('Escape');
      await dlg.waitFor({ state: 'detached' });
      return previews().at(-1).body.plan;
    };
    await ready(page);
    // the page opened on yesterday: the list is for what will be cooked, from today
    assert.equal((await shown(page))[0], D(15));
    assert.deepEqual(await build(1), { from: D(16), to: D(21), restore: [], shelf: true });
    await page.getByRole('link', { name: 'Next week' }).click();
    await page.waitForFunction(() => document.querySelector('.plan-day')?.dataset.day === '2026-12-21');
    assert.deepEqual(await build(2), { from: D(21), to: D(27), restore: [], shelf: true });
  }));

// ---- adding -----------------------------------------------------------------------------------------

test('add from a day: recipes planned lately first, a search, and a note instead; each a POST with an Idempotency-Key', () =>
  withPage(opts(), async ({ page, stub }) => {
    await ready(page);
    await page.getByRole('button', { name: 'Add to Thursday 17' }).click();
    const dlg = page.getByRole('dialog', { name: 'Add to Thursday 17' });
    await dlg.waitFor();
    await waitForRequests(stub, 'GET', '/api/meal-plan/recent');
    assert.equal(stub.log.find((r) => r.path === '/api/meal-plan/recent').query.limit, '5');
    await dlg.getByRole('heading', { name: 'Planned lately' }).waitFor();
    assert.equal(await dlg.getByRole('heading', { name: 'Newest recipes' }).count(), 1);
    assert.equal(await dlg.getByRole('searchbox', { name: 'Search recipes' }).evaluate((x) => x === document.activeElement), true);
    await dlg.getByRole('searchbox', { name: 'Search recipes' }).fill('rice');
    for (let i = 0; i < 100 && !stub.log.some((r) => r.path === '/api/recipes' && r.query.q === 'rice'); i += 1) await page.waitForTimeout(20);
    assert.equal(stub.log.find((r) => r.path === '/api/recipes' && r.query.q === 'rice').query.limit, '20');
    await dlg.getByRole('heading', { name: 'Planned lately' }).waitFor({ state: 'detached' });
    await dlg.locator('.plan-pick-item', { hasText: 'Lemon Rice' }).first().click();
    await waitForRequests(stub, 'POST', '/api/meal-plan/entries');
    const post = lastWrite(stub);
    assert.deepEqual(post.body, { day: D(17), recipe: 'rice-1', servings: 4 });
    assert.ok(post.headers['idempotency-key'], 'an Idempotency-Key');
    await dlg.waitFor({ state: 'detached' });
    await day(page, D(17)).locator('.plan-card', { hasText: 'Lemon Rice' }).waitFor();
    assert.equal((await idsOf(page, D(17))).length, 2);
    // a note
    await page.getByRole('button', { name: 'Add to Friday 18' }).click();
    const d2 = page.getByRole('dialog', { name: 'Add to Friday 18' });
    await d2.getByRole('button', { name: 'A note instead' }).click();
    await d2.getByRole('textbox', { name: 'Note' }).fill('Pizza night');
    await d2.getByRole('button', { name: 'Add note' }).click();
    await waitForRequests(stub, 'POST', '/api/meal-plan/entries', 2);
    assert.deepEqual(lastWrite(stub).body, { day: D(18), note: 'Pizza night' });
    await day(page, D(18)).locator('.plan-card', { hasText: 'Pizza night' }).waitFor();
  }));

test('add to the shelf: the picker without a note; the recipe lands at the end of the shelf (day: null)', () =>
  withPage(opts(), async ({ page, stub }) => {
    await ready(page);
    await page.getByRole('button', { name: 'Add to the shelf' }).locator('visible=true').click();
    const dlg = page.getByRole('dialog', { name: 'Add to the shelf' });
    await dlg.getByRole('heading', { name: 'Planned lately' }).waitFor();
    assert.equal(await dlg.getByRole('button', { name: 'A note instead' }).count(), 0, 'the shelf holds recipes only');
    await dlg.locator('.plan-pick-item', { hasText: 'Pancakes' }).first().click();
    await waitForRequests(stub, 'POST', '/api/meal-plan/entries');
    assert.deepEqual(lastWrite(stub).body, { day: null, recipe: 'pancakes-1', servings: 4 });
    await dlg.waitFor({ state: 'detached' });
    await shelf(page).locator('.plan-card', { hasText: 'Pancakes' }).waitFor();
    assert.equal((await shelfIds(page)).length, 3);
    assert.match(await lead(page), /, 3 on the shelf$/);
    // the new card's menu has the focus
    assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Actions for Pancakes');
  }));

test('"Add to meal plan" on the recipe page: Sometime above the next two weeks, the servings, then a message that opens the plan', () =>
  withPage(opts({ hash: '#/r/stew-1', stub: { mealPlanSeed: { entries: [{ id: 'x1', day: D(16), recipe: 'shakshuka' }, { id: 'x2', day: null, recipe: 'pancakes' }] } } }), async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Winter Stew', level: 1 }).waitFor();
    await page.getByRole('button', { name: 'More' }).first().click();
    const items = await menuItems(page);
    assert.deepEqual(items.slice(0, 2), ['Add to meal plan', 'Make a variation']);
    await page.getByRole('menuitem', { name: 'Add to meal plan' }).click();
    const dlg = page.getByRole('dialog', { name: 'Add to meal plan' });
    await dlg.waitFor();
    const radios = dlg.getByRole('radio');
    await radios.first().waitFor();
    assert.equal(await radios.count(), 15);
    assert.match(await dlg.locator('.plan-days-item').first().textContent(), /^Sometime.*On the shelf: Pancakes/);
    // today has Shakshuka: the first free day is chosen
    assert.match(await dlg.locator('.plan-days-item').nth(1).textContent(), /Wed 16.*Shakshuka/);
    assert.equal(await dlg.getByRole('radio', { name: /^Thu 17/ }).isChecked(), true);
    assert.equal(await dlg.getByRole('spinbutton', { name: 'Servings' }).inputValue(), '6');
    await dlg.getByRole('button', { name: 'More servings' }).click();
    await dlg.getByRole('radio', { name: /^Fri 18/ }).check();
    await dlg.getByRole('button', { name: 'Add to Friday 18' }).click();
    await waitForRequests(stub, 'POST', '/api/meal-plan/entries');
    assert.deepEqual(lastWrite(stub).body, { day: D(18), recipe: 'stew-1', servings: 7 });
    await toast(page, 'Winter Stew added to Friday 18.').getByRole('button', { name: 'Open the plan' }).click();
    await ready(page);
    assert.equal(await page.evaluate(() => location.hash), '#/plan/2026-12-18');
    await day(page, D(18)).locator('.plan-card', { hasText: 'Winter Stew' }).waitFor();
    // to the shelf
    await page.evaluate(() => { location.hash = '#/r/stew-1'; });
    await page.getByRole('heading', { name: 'Winter Stew', level: 1 }).waitFor();
    await page.getByRole('button', { name: 'More' }).first().click();
    await page.getByRole('menuitem', { name: 'Add to meal plan' }).click();
    await dlg.getByRole('radio', { name: /^Sometime/ }).check();
    await dlg.getByRole('button', { name: 'Add to the shelf' }).click();
    await waitForRequests(stub, 'POST', '/api/meal-plan/entries', 2);
    assert.deepEqual(lastWrite(stub).body, { day: null, recipe: 'stew-1', servings: 6 });
    await toast(page, 'Winter Stew added to the shelf.').getByRole('button', { name: 'Open the plan' }).click();
    await ready(page);
    assert.equal(await page.evaluate(() => location.hash), '#/plan');
    await shelf(page).locator('.plan-card', { hasText: 'Winter Stew' }).waitFor();
  }));

// ---- moving -----------------------------------------------------------------------------------------

test('Move… to another day, then Undo puts it back where it was', () =>
  withPage(opts(), async ({ page, stub }) => {
    await ready(page);
    const rev = revision(stub, 'm3');
    await cardMenu(page, 'm3');
    await page.getByRole('menuitem', { name: 'Move…' }).click();
    const dlg = page.getByRole('dialog', { name: 'Move Tomato Soup' });
    assert.equal(await dlg.getByRole('radio', { name: /^Thu 17/ }).isChecked(), true);
    assert.equal(await dlg.getByRole('radio').count(), 22, 'Sometime, the seven days on screen and the fourteen after them');
    const names = await dlg.locator('.plan-days-name').allTextContents();
    assert.deepEqual([names[0], names[1], ...names.slice(-2)], ['Sometime', 'Wed 16', 'Mon 4', 'Tue 5']);
    await dlg.getByRole('radio', { name: /^Sat 19/ }).check();
    const place = dlg.getByRole('combobox', { name: 'Place' });
    assert.deepEqual(await place.locator('option').allTextContents(), ['At the start', 'After Pancakes', 'At the end']);
    assert.equal(await place.inputValue(), 'end');
    await dlg.getByRole('button', { name: 'Move', exact: true }).click();
    await waitForRequests(stub, 'PATCH', '/api/meal-plan/entries/m3');
    assert.deepEqual(lastWrite(stub).body, { day: D(19), after: 'm5', expected_revision: rev });
    await dlg.waitFor({ state: 'detached' });
    await settle(page);
    assert.deepEqual(await idsOf(page, D(19)), ['m4', 'm5', 'm3']);
    await toast(page, 'Tomato Soup moved to Saturday 19.').getByRole('button', { name: 'Undo' }).click();
    await waitForRequests(stub, 'PATCH', '/api/meal-plan/entries/m3', 2);
    assert.deepEqual(lastWrite(stub).body, { day: D(17), expected_revision: rev + 1 });
    await day(page, D(17)).locator('.plan-card[data-entry-id="m3"]').waitFor();
  }));

test('at 360px the Move dialog puts a card in another place of its own day', () =>
  withPage(opts({ viewport: PHONE }), async ({ page, stub }) => {
    await ready(page);
    await cardMenu(page, 'm5');
    await page.getByRole('menuitem', { name: 'Move…' }).click();
    const dlg = page.getByRole('dialog', { name: 'Move Garlic Pasta' });
    const place = dlg.getByRole('combobox', { name: 'Place' });
    assert.equal(await place.inputValue(), 'end', 'where it is now');
    // nothing changed: nothing is sent
    await dlg.getByRole('button', { name: 'Move', exact: true }).click();
    await dlg.waitFor({ state: 'detached' });
    assert.equal(writes(stub).length, 0);
    await cardMenu(page, 'm5');
    await page.getByRole('menuitem', { name: 'Move…' }).click();
    await page.getByRole('dialog', { name: 'Move Garlic Pasta' }).getByRole('combobox', { name: 'Place' }).selectOption({ label: 'At the start' });
    await page.getByRole('dialog', { name: 'Move Garlic Pasta' }).getByRole('button', { name: 'Move', exact: true }).click();
    await waitForRequests(stub, 'PATCH', '/api/meal-plan/entries/m5');
    assert.deepEqual(lastWrite(stub).body, { day: D(19), before: 'm4', expected_revision: revision(stub, 'm5') - 1 });
    await settle(page);
    assert.deepEqual(await idsOf(page, D(19)), ['m5', 'm4']);
    // the focus is back on the card's menu
    assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Actions for Garlic Pasta');
  }));

test('the shelf by keyboard: Move… offers Sometime with a place, which moves the last shelf card to the front, and sends a day\'s meal to the shelf', () =>
  withPage(opts(), async ({ page, stub }) => {
    await ready(page);
    // the last shelf card to the front, with the keyboard only
    await card(page, 's2').locator('.plan-card-more').focus();
    await page.keyboard.press('Enter');
    await page.getByRole('menuitem', { name: 'Move…' }).waitFor();
    await page.keyboard.press('ArrowDown');
    for (let i = 0; i < 6 && await page.evaluate(() => document.activeElement.textContent.trim()) !== 'Move…'; i += 1) await page.keyboard.press('ArrowDown');
    await page.keyboard.press('Enter');
    const dlg = page.getByRole('dialog', { name: 'Move Green Salad' });
    await dlg.waitFor();
    assert.equal(await dlg.getByRole('radio', { name: /^Sometime/ }).isChecked(), true);
    assert.equal(await page.evaluate(() => document.activeElement.value), 'shelf', 'the focus is on the chosen place');
    const place = dlg.getByRole('combobox', { name: 'Place' });
    assert.deepEqual(await place.locator('option').allTextContents(), ['At the start', 'At the end']);
    assert.equal(await place.inputValue(), 'end');
    await place.focus();
    await place.selectOption({ label: 'At the start' });
    await dlg.getByRole('button', { name: 'Move', exact: true }).focus();
    await page.keyboard.press('Enter');
    await waitForRequests(stub, 'PATCH', '/api/meal-plan/entries/s2');
    assert.deepEqual(lastWrite(stub).body, { day: null, before: 's1', expected_revision: 1 });
    await toast(page, 'Green Salad moved to the shelf.').waitFor();
    await settle(page);
    assert.deepEqual(await shelfIds(page), ['s2', 's1']);
    // a day's meal onto the shelf, after Lemon Rice
    await cardMenu(page, 'm3');
    await page.getByRole('menuitem', { name: 'Move…' }).click();
    const d2 = page.getByRole('dialog', { name: 'Move Tomato Soup' });
    await d2.getByRole('radio', { name: /^Sometime/ }).check();
    assert.deepEqual(await d2.getByRole('combobox', { name: 'Place' }).locator('option').allTextContents(), ['At the start', 'After Green Salad', 'At the end']);
    await d2.getByRole('button', { name: 'Move', exact: true }).click();
    await waitForRequests(stub, 'PATCH', '/api/meal-plan/entries/m3');
    assert.deepEqual(lastWrite(stub).body, { day: null, after: 's1', expected_revision: 1 });
    await settle(page);
    assert.deepEqual(await shelfIds(page), ['s2', 's1', 'm3']);
    assert.deepEqual(await idsOf(page, D(17)), []);
    assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Actions for Tomato Soup');
    // leftovers and notes cannot go to the shelf: their dialog has no Sometime
    await cardMenu(page, 'n1');
    await page.getByRole('menuitem', { name: 'Move…' }).click();
    assert.equal(await page.getByRole('dialog').getByRole('radio', { name: /^Sometime/ }).count(), 0);
  }));

test('To the shelf: the meal\'s leftovers are removed and named; Undo brings back the meal, its place, its tick and its leftovers in one PATCH', () =>
  withPage(opts({ hash: MON, stub: { mealPlanSeed: { entries: [
    { id: 'm1', day: D(14), recipe: 'winter-stew', servings: 5 },
    { id: 'm1b', day: D(14), recipe: 'tomato-soup' },
    { id: 'l1', day: D(15), leftover_of: 'm1' },
    { id: 'm2', day: D(16), recipe: 'shakshuka', done: true },
    { id: 'l2', day: D(17), leftover_of: 'm2' },
    { id: 'l3', day: D(18), leftover_of: 'm2' },
  ] } } }), async ({ page, stub }) => {
    await ready(page);
    await cardMenu(page, 'm1');
    await page.getByRole('menuitem', { name: 'To the shelf' }).click();
    await waitForRequests(stub, 'PATCH', '/api/meal-plan/entries/m1');
    assert.deepEqual(lastWrite(stub).body, { day: null, expected_revision: 1 });
    const t = toast(page, 'Winter Stew moved to the shelf. Its leftovers on Tuesday 15 were removed.');
    await t.waitFor();
    await card(page, 'l1').waitFor({ state: 'detached' });
    assert.deepEqual(await shelfIds(page), ['m1']);
    await t.getByRole('button', { name: 'Undo' }).click();
    await waitForRequests(stub, 'PATCH', '/api/meal-plan/entries/m1', 2);
    assert.deepEqual(lastWrite(stub).body, { day: D(14), before: 'm1b', expected_revision: 2, restore_leftovers: ['l1'] });
    await card(page, 'l1').waitFor();
    assert.deepEqual(await idsOf(page, D(14)), ['m1', 'm1b']);
    assert.equal(await shelf(page).locator('.plan-card').count(), 0);
    // a ticked meal with two leftovers: it loses its tick on the shelf; Undo sets it again
    await cardMenu(page, 'm2');
    await page.getByRole('menuitem', { name: 'To the shelf' }).click();
    await waitForRequests(stub, 'PATCH', '/api/meal-plan/entries/m2');
    const t2 = toast(page, 'Shakshuka moved to the shelf. Its 2 leftovers were removed.');
    await t2.waitFor();
    await settle(page);
    assert.doesNotMatch(await card(page, 'm2').getAttribute('class'), /is-done/);
    await t2.getByRole('button', { name: 'Undo' }).click();
    await waitForRequests(stub, 'PATCH', '/api/meal-plan/entries/m2', 2);
    assert.deepEqual(lastWrite(stub).body, { day: D(16), expected_revision: 2, restore_leftovers: ['l2', 'l3'], done: true });
    await day(page, D(16)).locator('.plan-card.is-done[data-entry-id="m2"]').waitFor();
    assert.equal(await page.locator('.plan-card[data-entry-id^="l"]').count(), 3);
  }));

test('dragging with a mouse at 1280px: to another day and within a day, the same PATCH', () =>
  withPage(opts(), async ({ page, stub }) => {
    await ready(page);
    assert.equal(await card(page, 'm2').getAttribute('draggable'), 'true');
    await dragToDay(page, 'm2', D(18));
    await waitForRequests(stub, 'PATCH', '/api/meal-plan/entries/m2');
    assert.deepEqual(lastWrite(stub).body, { day: D(18), after: 'n1', expected_revision: 1 });
    await toast(page, 'Shakshuka moved to Friday 18.').waitFor();
    await settle(page);
    assert.deepEqual(await idsOf(page, D(18)), ['n1', 'm2']);
    // within a day: Garlic Pasta above Pancakes
    const top = await card(page, 'm4').boundingBox();
    await card(page, 'm5').dragTo(card(page, 'm4'), { targetPosition: { x: top.width / 2, y: 5 } });
    await waitForRequests(stub, 'PATCH', '/api/meal-plan/entries/m5');
    assert.deepEqual(lastWrite(stub).body, { day: D(19), before: 'm4', expected_revision: 1 });
    await settle(page);
    assert.deepEqual(await idsOf(page, D(19)), ['m5', 'm4']);
    // the first column to the last
    await dragToDay(page, 'm5', D(22));
    await waitForRequests(stub, 'PATCH', '/api/meal-plan/entries/m5', 2);
    assert.deepEqual(lastWrite(stub).body, { day: D(22), after: 'm7', expected_revision: 2 });
    await settle(page);
    assert.equal(await page.locator('.is-drop-target, .plan-drop-line, .is-dragging, .plan-drag-picture').count(), 0, 'nothing of the drag is left');
  }));

test('dragging with the shelf: from a day onto the shelf, from the shelf onto a day, and between shelf cards', () =>
  withPage(opts(), async ({ page, stub }) => {
    await ready(page);
    assert.equal(await card(page, 's1').getAttribute('draggable'), 'true');
    await dragToShelf(page, 'm3');
    await waitForRequests(stub, 'PATCH', '/api/meal-plan/entries/m3');
    assert.deepEqual(lastWrite(stub).body, { day: null, after: 's2', expected_revision: 1 });
    await toast(page, 'Tomato Soup moved to the shelf.').waitFor();
    await settle(page);
    assert.deepEqual(await shelfIds(page), ['s1', 's2', 'm3']);
    // between shelf cards: Tomato Soup in front of Green Salad
    const g = await card(page, 's2').boundingBox();
    await card(page, 'm3').dragTo(card(page, 's2'), { targetPosition: { x: 10, y: g.height / 2 } });
    await waitForRequests(stub, 'PATCH', '/api/meal-plan/entries/m3', 2);
    assert.deepEqual(lastWrite(stub).body, { day: null, before: 's2', expected_revision: 2 });
    await settle(page);
    assert.deepEqual(await shelfIds(page), ['s1', 'm3', 's2']);
    // from the shelf onto a day
    await dragToDay(page, 's1', D(18));
    await waitForRequests(stub, 'PATCH', '/api/meal-plan/entries/s1');
    assert.deepEqual(lastWrite(stub).body, { day: D(18), after: 'n1', expected_revision: 1 });
    await toast(page, 'Lemon Rice moved to Friday 18.').waitFor();
    await settle(page);
    assert.deepEqual(await idsOf(page, D(18)), ['n1', 's1']);
    assert.deepEqual(await shelfIds(page), ['m3', 's2']);
    assert.equal(await page.locator('.is-drop-target, .plan-drop-line, .is-dragging, .plan-drag-picture').count(), 0, 'nothing of the drag is left');
  }));

test('a drag ended with Escape sends nothing and leaves nothing behind; a note dragged over the shelf does not mark it', () =>
  withPage(opts(), async ({ page, stub }) => {
    await ready(page);
    const from = await card(page, 'm2').boundingBox();
    const to = await day(page, D(18)).boundingBox();
    await page.mouse.move(from.x + from.width / 2, from.y + from.height / 2);
    await page.mouse.down();
    await page.mouse.move(from.x + from.width / 2 + 10, from.y + from.height / 2 + 10);
    await page.mouse.move(to.x + 30, to.y + to.height - 20, { steps: 6 });
    await page.mouse.move(to.x + 32, to.y + to.height - 18);
    await day(page, D(18)).and(page.locator('.is-drop-target')).waitFor();
    assert.equal(await page.locator('.plan-drop-line').count(), 1, 'a line shows where it would go');
    // the shelf says what a drop there does
    assert.equal(await shelf(page).locator('.plan-shelf-hint').textContent(), 'Drop here to take the day away');
    // what moves with the pointer is a tipped copy of the card, kept off screen and out of the plan
    const picture = page.locator('body > .plan-drag-picture[inert] > .plan-card');
    assert.equal(await picture.count(), 1);
    assert.match(await picture.evaluate((x) => getComputedStyle(x).transform), /^matrix\(0\.99/);
    assert.equal(await picture.evaluate((x) => x.getBoundingClientRect().right < 0), true);
    assert.equal(await page.locator('.plan-card[data-entry-id="m2"]').count(), 1, 'the copy is not a card of the plan');
    await page.keyboard.press('Escape');
    // the drag is over: letting go of the button after it drops nothing
    await page.mouse.up();
    await settle(page);
    assert.equal(writes(stub).length, 0);
    assert.deepEqual(await idsOf(page, D(16)), ['m2']);
    assert.equal(await page.locator('.is-drop-target, .plan-drop-line, .is-dragging, .plan-drag-picture').count(), 0, 'nothing of the drag is left');
    assert.equal(await shelf(page).locator('.plan-shelf-hint').textContent(), 'Meals without a day');
    // a note over the shelf: not marked, no line
    const n = await card(page, 'n1').boundingBox();
    const s = await shelf(page).boundingBox();
    await page.mouse.move(n.x + n.width / 2, n.y + n.height / 2);
    await page.mouse.down();
    await page.mouse.move(n.x + n.width / 2 + 10, n.y + 10);
    await page.mouse.move(s.x + s.width - 60, s.y + 40, { steps: 6 });
    await page.mouse.move(s.x + s.width - 58, s.y + 42);
    await settle(page);
    assert.doesNotMatch(await shelf(page).getAttribute('class'), /is-drop-target/);
    assert.equal(await shelf(page).locator('.plan-drop-line').count(), 0);
    await page.mouse.up();
    await settle(page);
    assert.equal(writes(stub).length, 0);
  }));

test('leftovers: a meal cannot move after its leftovers and leftovers not before their meal; the server\'s refusal is shown', () =>
  withPage(opts({ hash: MON, allowHttp: [400], stub: { mealPlanSeed: { entries: SEED.entries.map((e) => (e.id === 'l1' ? { ...e, done: false } : e)) } } }), async ({ page, stub }) => {
    await ready(page);
    // the meal: no day after its leftovers (Tue 15) is offered, and the page says why; the shelf is
    await cardMenu(page, 'm1');
    await page.getByRole('menuitem', { name: 'Move…' }).click();
    let dlg = page.getByRole('dialog', { name: 'Move Winter Stew' });
    assert.match(await dlg.locator('.plan-rule').textContent(), /Its leftovers are on Tue 15 December\. To move it later, move the leftovers first\. On the shelf its leftovers are removed\./);
    assert.deepEqual(await dlg.locator('.plan-days-name').allTextContents(), ['Sometime', 'Mon 14', 'Tue 15']);
    await dlg.getByRole('button', { name: 'Cancel' }).click();
    // the leftovers: no day before their meal, and no shelf
    await cardMenu(page, 'l1');
    await page.getByRole('menuitem', { name: 'Move…' }).click();
    dlg = page.getByRole('dialog', { name: 'Move Winter Stew' });
    assert.match(await dlg.locator('.plan-rule').textContent(), /Leftovers cannot be before their meal, which is on Mon 14 December\./);
    assert.equal((await dlg.locator('.plan-days-name').allTextContents())[0], 'Mon 14');
    await dlg.getByRole('button', { name: 'Cancel' }).click();
    // leftovers of a meal before the row: every day offered
    await cardMenu(page, 'l0');
    await page.getByRole('menuitem', { name: 'Move…' }).click();
    dlg = page.getByRole('dialog', { name: 'Move Lemon Rice' });
    assert.equal(await dlg.getByRole('radio').count(), 21);
    await dlg.getByRole('button', { name: 'Cancel' }).click();
    // a new set of leftovers: from the meal's day on
    await cardMenu(page, 'm3');
    await page.getByRole('menuitem', { name: 'Leftovers on another day…' }).click();
    dlg = page.getByRole('dialog', { name: 'Leftovers of Tomato Soup' });
    assert.equal((await dlg.locator('.plan-days-name').allTextContents())[0], 'Thu 17');
    assert.equal(await dlg.getByRole('radio', { name: /^Fri 18/ }).isChecked(), true);
    await dlg.getByRole('button', { name: 'Add leftovers' }).click();
    await waitForRequests(stub, 'POST', '/api/meal-plan/entries');
    assert.deepEqual(lastWrite(stub).body, { day: D(18), leftover_of: 'm3' });
    await toast(page, 'Leftovers of Tomato Soup added to Friday 18.').waitFor();
    await day(page, D(18)).locator('.plan-card.is-leftover', { hasText: 'Tomato Soup' }).waitFor();
    // someone else put leftovers of Shakshuka on Thursday the page does not know of yet: the
    // server refuses the move, and the dialog says so
    await cardMenu(page, 'm2');
    stub.planEdit((s, { add }) => add({ id: 'lx', day: D(17), leftover_of: 'm2' }));
    await page.getByRole('menuitem', { name: 'Move…' }).click();
    dlg = page.getByRole('dialog', { name: 'Move Shakshuka' });
    await dlg.getByRole('radio', { name: /^Sat 19/ }).check();
    await dlg.getByRole('button', { name: 'Move', exact: true }).click();
    await dlg.locator('.plan-dialog-msg .error-banner, .plan-dialog-msg [role=alert]').first().waitFor();
    assert.match(await dlg.locator('.plan-dialog-msg').textContent(), /leftovers/i);
    assert.equal(stub.planState().entries.get('m2').day, D(16), 'not moved');
    await dlg.getByRole('button', { name: 'Cancel' }).click();
    await day(page, D(17)).locator('.plan-card[data-entry-id="lx"]').waitFor();
  }));

// ---- ticks ------------------------------------------------------------------------------------------

test('the tick: "Cooked" by pointer and by the menu with the keyboard; a ticked card is quieter and stays; the tick comes off again', () =>
  withPage(opts(), async ({ page, stub }) => {
    await ready(page);
    const tick = card(page, 'm2').getByRole('button', { name: 'Cooked: Shakshuka' });
    assert.equal(await tick.getAttribute('aria-pressed'), 'false');
    const look = () => card(page, 'm2').evaluate((x) => ({ shadow: getComputedStyle(x).boxShadow, title: getComputedStyle(x.querySelector('.plan-card-title')).color,
      // a picture fades; a letter in its place keeps its contrast
      pic: x.querySelector('.plan-card-pic img') ? getComputedStyle(x.querySelector('.plan-card-pic img')).opacity : null }));
    const before = await look();
    await tick.click();
    await waitForRequests(stub, 'PATCH', '/api/meal-plan/entries/m2');
    assert.deepEqual(lastWrite(stub).body, { done: true, expected_revision: 1 });
    await card(page, 'm2').and(page.locator('.is-done')).waitFor();
    assert.equal(await card(page, 'm2').getByRole('button', { name: 'Cooked: Shakshuka' }).getAttribute('aria-pressed'), 'true');
    const after = await look();
    if (before.pic != null) assert.ok(Number(after.pic) < Number(before.pic), 'the picture is quieter');
    assert.notEqual(after.title, before.title, 'the title is quieter');
    assert.notEqual(after.shadow, before.shadow, 'the card is flat');
    assert.deepEqual(await idsOf(page, D(16)), ['m2'], 'it stays on its day');
    // the focus stays on the tick
    assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Cooked: Shakshuka');
    assert.equal(await page.locator('#toasts .toast').count(), 0, 'a tick on a day says nothing in a message');
    // off again
    await card(page, 'm2').getByRole('button', { name: 'Cooked: Shakshuka' }).click();
    await waitForRequests(stub, 'PATCH', '/api/meal-plan/entries/m2', 2);
    assert.deepEqual(lastWrite(stub).body, { done: false, expected_revision: 2 });
    await page.waitForFunction(() => !document.querySelector('[data-entry-id="m2"]').classList.contains('is-done'));
    // a later day can be ticked too, from the card's menu with the keyboard
    await card(page, 'm7').locator('.plan-card-more').focus();
    await page.keyboard.press('Enter');
    await page.getByRole('menuitem', { name: 'Cooked', exact: true }).waitFor();
    for (let i = 0; i < 8 && await page.evaluate(() => document.activeElement.textContent.trim()) !== 'Cooked'; i += 1) await page.keyboard.press('ArrowDown');
    await page.keyboard.press('Enter');
    await waitForRequests(stub, 'PATCH', '/api/meal-plan/entries/m7');
    assert.deepEqual(lastWrite(stub).body, { done: true, expected_revision: 1 });
    await card(page, 'm7').and(page.locator('.is-done')).waitFor();
    await cardMenu(page, 'm7');
    assert.ok((await menuItems(page)).includes('Not cooked'));
    assert.ok(!(await menuItems(page)).includes('Shift from here'), 'a ticked card does not shift');
  }));

test('"Cooked today" on a shelf card puts the meal on today, ticked; Undo puts it back at its place on the shelf, unticked', () =>
  withPage(opts(), async ({ page, stub }) => {
    await ready(page);
    await card(page, 's1').getByRole('button', { name: 'Cooked today: Lemon Rice' }).click();
    await waitForRequests(stub, 'PATCH', '/api/meal-plan/entries/s1');
    assert.deepEqual(lastWrite(stub).body, { day: D(16), done: true, expected_revision: 1 });
    const t = toast(page, 'Lemon Rice cooked today. It is on Wednesday 16.');
    await t.waitFor();
    await day(page, D(16)).locator('.plan-card.is-done[data-entry-id="s1"]').waitFor();
    assert.deepEqual(await shelfIds(page), ['s2']);
    await t.getByRole('button', { name: 'Undo' }).click();
    await waitForRequests(stub, 'PATCH', '/api/meal-plan/entries/s1', 2);
    assert.deepEqual(lastWrite(stub).body, { day: null, before: 's2', done: false, expected_revision: 2 });
    await settle(page);
    assert.deepEqual(await shelfIds(page), ['s1', 's2']);
    assert.equal(stub.planState().entries.get('s1').done_at, null);
    // the same from the menu
    await cardMenu(page, 's2');
    await page.getByRole('menuitem', { name: 'Cooked today' }).click();
    await waitForRequests(stub, 'PATCH', '/api/meal-plan/entries/s2');
    assert.deepEqual(lastWrite(stub).body, { day: D(16), done: true, expected_revision: 1 });
  }));

// ---- removing ---------------------------------------------------------------------------------------

test('Remove from the menu, then Undo brings the same entry back (POST .../restore); also from the shelf', () =>
  withPage(opts(), async ({ page, stub }) => {
    await ready(page);
    await cardMenu(page, 'm3');
    await page.getByRole('menuitem', { name: 'Remove' }).click();
    await waitForRequests(stub, 'DELETE', '/api/meal-plan/entries/m3');
    assert.equal(lastWrite(stub).body, null, 'no body');
    await card(page, 'm3').waitFor({ state: 'detached' });
    await toast(page, 'Tomato Soup removed from Thursday 17.').getByRole('button', { name: 'Undo' }).click();
    await waitForRequests(stub, 'POST', '/api/meal-plan/entries/m3/restore');
    assert.deepEqual(lastWrite(stub).body, {});
    await card(page, 'm3').waitFor();
    await cardMenu(page, 's1');
    await page.getByRole('menuitem', { name: 'Remove' }).click();
    await toast(page, 'Lemon Rice removed from the shelf.').getByRole('button', { name: 'Undo' }).click();
    await waitForRequests(stub, 'POST', '/api/meal-plan/entries/s1/restore');
    await card(page, 's1').waitFor();
  }));

test('the ×: on the card under the pointer or holding the keyboard focus, on a day and on the shelf; one click removes, with Undo', () =>
  withPage(opts(), async ({ page, stub }) => {
    await ready(page);
    const opacity = (id) => card(page, id).locator('.plan-card-x').evaluate((x) => getComputedStyle(x).opacity);
    assert.equal(await opacity('m3'), '0');
    await card(page, 'm3').hover();
    assert.equal(await opacity('m3'), '1');
    assert.equal(await opacity('m2'), '0', 'only the card under the pointer');
    const x = card(page, 'm3').getByRole('button', { name: 'Remove Tomato Soup' });
    // opposite the tick: the × on the left, the tick on the right
    const [bx, bt] = [await x.boundingBox(), await card(page, 'm3').locator('.plan-tick').boundingBox()];
    assert.ok(bx.x < bt.x && Math.abs(bx.y - bt.y) < 8, 'opposite the tick');
    await x.click();
    await waitForRequests(stub, 'DELETE', '/api/meal-plan/entries/m3');
    await card(page, 'm3').waitFor({ state: 'detached' });
    await toast(page, 'Tomato Soup removed from Thursday 17.').getByRole('button', { name: 'Undo' }).click();
    await card(page, 'm3').waitFor();
    // the keyboard: Tab from the card's link to its tick and then the ×
    await page.mouse.move(5, 5);
    await card(page, 's2').locator('a.plan-card-link').focus();
    await page.keyboard.press('Tab');
    assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Cooked today: Green Salad');
    assert.equal(await opacity('s2'), '1', 'shown while the card holds the keyboard focus');
    await page.keyboard.press('Tab');
    assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Remove Green Salad');
    await page.keyboard.press('Enter');
    await waitForRequests(stub, 'DELETE', '/api/meal-plan/entries/s2');
    await toast(page, 'Green Salad removed from the shelf.').waitFor();
    // the focus goes to the shelf's Add
    assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Add to the shelf');
  }));

// ---- shifting ---------------------------------------------------------------------------------------

test('"Shift uncooked meals a day": a free day ahead asks "Stop at …" or "Move everything"; the message counts the meals, Undo puts them back', () =>
  withPage(opts({ allowHttp: [409] }), async ({ page, stub }) => {
    await ready(page);
    const shifts = () => stub.log.filter((r) => r.method === 'POST' && r.path === '/api/meal-plan/shift');
    await page.getByRole('button', { name: 'More', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Shift uncooked meals a day' }).click();
    // Friday 18 holds only a note: it is free, and four meals lie after it
    const ask = page.getByRole('dialog', { name: 'Shift uncooked meals' });
    await ask.waitFor();
    assert.equal(await ask.locator('.plan-shift-question').textContent(), 'Friday 18 is free. Stop there, or move the 4 meals after it too?');
    assert.deepEqual(shifts()[0].body, { from: D(16) });
    assert.equal(writes(stub).length, 1, 'nothing moved yet');
    await ask.getByRole('button', { name: 'Stop at Friday' }).click();
    for (let i = 0; i < 100 && shifts().length < 2; i += 1) await page.waitForTimeout(20);
    assert.deepEqual(shifts()[1].body, { from: D(16), reach: 'free_day' });
    const t = toast(page, '2 meals moved a day later, up to Friday 18.');
    await t.waitFor();
    await settle(page);
    assert.deepEqual(await idsOf(page, D(17)), ['m2']);
    assert.deepEqual(await idsOf(page, D(18)), ['n1', 'm3'], 'the moved meal comes after what stays');
    assert.deepEqual(await idsOf(page, D(19)), ['m4', 'm5'], 'past the free day nothing moved');
    assert.ok(shifts()[1].headers['idempotency-key']);
    await t.getByRole('button', { name: 'Undo' }).click();
    for (let i = 0; i < 100 && shifts().length < 3; i += 1) await page.waitForTimeout(20);
    const undo = shifts()[2].body.undo;
    assert.deepEqual(undo.map((x) => [x.id, x.day]), [['m2', D(16)], ['m3', D(17)]]);
    await settle(page);
    assert.deepEqual(await idsOf(page, D(16)), ['m2']);
    assert.deepEqual(await idsOf(page, D(17)), ['m3']);
    // again, moving everything: notes and the shelf stay
    await page.getByRole('button', { name: 'More', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Shift uncooked meals a day' }).click();
    await ask.getByRole('button', { name: 'Move everything' }).click();
    await toast(page, '6 meals moved a day later, up to Wednesday 23.').waitFor();
    assert.deepEqual(shifts().at(-1).body, { from: D(16), reach: 'all' });
    assert.equal(entryDay(stub, 'n1'), D(18));
    assert.equal(entryDay(stub, 'm7'), D(23));
    assert.equal(entryDay(stub, 's1'), null);
    // Cancel asks nothing more
    await page.getByRole('button', { name: 'More', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Shift uncooked meals a day' }).click();
    const n = shifts().length;
    await ask.getByRole('button', { name: 'Cancel' }).click();
    await settle(page);
    assert.equal(shifts().length, n);
  }));

test('"Shift from here": that card, the ones below it on its day and every later meal; ticked ones and leftovers whose meal stays; Undo after a second person\'s change', () =>
  withPage(opts({ allowHttp: [409], stub: { mealPlanSeed: { entries: [
    { id: 'a1', day: D(16), recipe: 'shakshuka' },
    { id: 'a2', day: D(16), recipe: 'tomato-soup' },
    { id: 'a3', day: D(16), recipe: 'pancakes' },
    { id: 'b1', day: D(17), recipe: 'garlic-pasta', done: true },
    { id: 'b2', day: D(17), recipe: 'green-salad' },
    { id: 'c1', day: D(18), recipe: 'winter-stew' },
    { id: 'c2', day: D(18), leftover_of: 'c1', done: true },
  ] } } }), async ({ page, stub }) => {
    await ready(page);
    await cardMenu(page, 'a2');
    await page.getByRole('menuitem', { name: 'Shift from here' }).click();
    await toast(page, '3 meals moved a day later, up to Friday 18.').waitFor();
    const t = toast(page, 'Winter Stew stays on Friday 18: its leftovers there do not move.');
    await t.waitFor();
    const body = stub.log.filter((r) => r.path === '/api/meal-plan/shift').at(-1).body;
    assert.deepEqual(body, { entry: 'a2' });
    await settle(page);
    assert.deepEqual(await idsOf(page, D(16)), ['a1'], 'the card above stays');
    assert.deepEqual(await idsOf(page, D(17)), ['b1', 'a2', 'a3'], 'the ticked card stays; the moved ones come after it');
    assert.deepEqual(await idsOf(page, D(18)), ['c1', 'c2', 'b2']);
    // someone changes a moved meal: Undo changes nothing and says so
    stub.planEdit((s) => { s.entries.get('a3').revision += 1; });
    await t.getByRole('button', { name: 'Undo' }).click();
    await toast(page, 'Undo changed nothing: one of these meals was changed meanwhile.').waitFor();
    assert.equal(entryDay(stub, 'a2'), D(17));
  }));

// ---- servings, notes, polling, settings -------------------------------------------------------------

test('Change servings… sends the servings; a stale revision says the plan changed', () =>
  withPage(opts({ hash: MON, allowHttp: [409] }), async ({ page, stub }) => {
    await ready(page);
    await cardMenu(page, 'm1');
    await page.getByRole('menuitem', { name: 'Change servings…' }).click();
    const dlg = page.getByRole('dialog', { name: 'Servings of Winter Stew' });
    assert.equal(await dlg.getByRole('spinbutton', { name: 'Servings' }).inputValue(), '5');
    await dlg.getByRole('button', { name: 'More servings' }).click();
    await dlg.getByRole('button', { name: 'Save' }).click();
    await waitForRequests(stub, 'PATCH', '/api/meal-plan/entries/m1');
    assert.deepEqual(lastWrite(stub).body, { servings: 6, expected_revision: 1 });
    await toast(page, 'Winter Stew: 6 servings.').waitFor();
    await card(page, 'm1').filter({ hasText: '6 servings' }).waitFor();
    // someone changed it meanwhile
    stub.planEdit((s) => { const e = s.entries.get('m1'); e.servings = 2; e.revision += 1; });
    await cardMenu(page, 'm1');
    await page.getByRole('menuitem', { name: 'Change servings…' }).click();
    await page.getByRole('dialog', { name: 'Servings of Winter Stew' }).getByRole('button', { name: 'Fewer servings' }).click();
    await page.getByRole('dialog', { name: 'Servings of Winter Stew' }).getByRole('button', { name: 'Save' }).click();
    await toast(page, 'The plan was changed meanwhile. It is shown as it is now.').waitFor();
    await page.waitForFunction(() => /2 servings/.test(document.querySelector('[data-entry-id="m1"]').textContent));
  }));

test('Edit note… sends the new text', () =>
  withPage(opts(), async ({ page, stub }) => {
    await ready(page);
    await cardMenu(page, 'n1');
    await page.getByRole('menuitem', { name: 'Edit note…' }).click();
    const dlg = page.getByRole('dialog', { name: 'Edit note' });
    const box = dlg.getByRole('textbox', { name: 'Note' });
    assert.equal(await box.inputValue(), 'Eating out');
    await box.fill('Dinner at Grandma’s');
    await dlg.getByRole('button', { name: 'Save' }).click();
    await waitForRequests(stub, 'PATCH', '/api/meal-plan/entries/n1');
    assert.deepEqual(lastWrite(stub).body, { note: 'Dinner at Grandma’s', expected_revision: 1 });
    await card(page, 'n1').filter({ hasText: 'Dinner at Grandma’s' }).waitFor();
  }));

test('a change made by someone else shows within a few seconds (GET /api/meal-plan/changes), on a day and on the shelf', () =>
  withPage(opts(), async ({ page, stub }) => {
    await ready(page);
    await waitForRequests(stub, 'GET', '/api/meal-plan/changes');
    assert.ok(stub.log.find((r) => r.path === '/api/meal-plan/changes').query.since);
    stub.planEdit((s, { add }) => { add({ id: 'z1', day: D(20), recipe: 'green-salad' }); add({ id: 'z2', day: null, recipe: 'pancakes' }); });
    await card(page, 'z1').waitFor({ timeout: 8000 });
    assert.match(await card(page, 'z1').textContent(), /Green Salad/);
    assert.deepEqual(await shelfIds(page), ['s1', 's2', 'z2']);
  }));

test('Settings: the meal plan section switches it on with the first day of the week; GET /api/me follows', () =>
  withPage({ login: 'admin', hash: '#/settings/meal-plan', stub: { accounts: [{ name: 'admin', password: 'adminpass', role: 'admin' }] } }, async ({ page, stub }) => {
    const r = page.getByRole('region', { name: 'Meal plan', exact: true });
    await r.waitFor();
    const sw = r.getByRole('checkbox', { name: 'Meal plan' }).or(r.getByRole('switch', { name: 'Meal plan' }));
    assert.equal(await sw.isChecked(), false);
    assert.equal(await r.getByRole('combobox', { name: 'First day of the week' }).isVisible(), false, 'hidden while off');
    await sw.check();
    await r.getByRole('combobox', { name: 'First day of the week' }).selectOption('sunday');
    await r.getByRole('button', { name: 'Save', exact: true }).click();
    await waitForRequests(stub, 'PUT', '/api/settings');
    assert.deepEqual(stub.log.filter((x) => x.method === 'PUT' && x.path === '/api/settings').at(-1).body.set, { 'meal_plan.enabled': true, 'meal_plan.week_start': 'sunday' });
    const me = await page.evaluate(() => fetch('/api/me').then((x) => x.json()));
    assert.deepEqual(me.meal_plan, { enabled: true, week_start: 'sunday', home_today: false, feed_enabled: false });
    await page.locator('.topbar .plan-link').waitFor();
  }));
