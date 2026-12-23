'use strict';
// The meal plan (docs/MEAL_PLAN.md section 2, views/meal-plan.js and views/meal-plan-add.js): the
// entry in the top bar and the menu, the week at a phone, tablet and desktop width, adding from
// the picker and from the recipe page, moving (dialog and dragging) with Undo, removing with Undo,
// servings, leftovers, notes, a deleted recipe, a change made by someone else, the switch and the
// rights, and the Settings section. Against the stub of tests/ui/lib/stub-meal-plan.cjs; the
// clock is fixed on Wednesday 16 December 2026, so the weeks on screen are Mon 14 to Sun 20 and
// Mon 21 to Sun 27.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { PLAN_ON } = require('./lib/stub-meal-plan.cjs');
after(closeBrowser);

const NOW = '2026-12-16T12:00:00';
const D = (n) => `2026-12-${String(n).padStart(2, '0')}`;
const SEED = { entries: [
  { id: 'm0', day: D(9), recipe: 'lemon-rice', servings: 4 },
  { id: 'l0', day: D(14), leftover_of: 'm0' },
  { id: 'm1', day: D(14), recipe: 'winter-stew', servings: 5 },
  { id: 'l1', day: D(15), leftover_of: 'm1' },
  { id: 'm2', day: D(16), recipe: 'shakshuka' },
  { id: 'm3', day: D(17), recipe: 'tomato-soup' },
  { id: 'n1', day: D(18), note: 'Eating out' },
  { id: 'm4', day: D(19), recipe: 'pancakes', servings: 6 },
  { id: 'm5', day: D(19), recipe: 'garlic-pasta', servings: 2 },
  { id: 'm6', day: D(20), recipe_id: 'gone-1', recipe_title: 'Shepherd’s Pie' },
  // the second week: a recipe on Tuesday (the second column) and a note on Sunday (the last)
  { id: 'm7', day: D(22), recipe: 'green-salad' },
  { id: 'n2', day: D(27), note: 'Leftover party' },
] };
const STUB = { pictures: true, mealPlan: PLAN_ON, mealPlanSeed: SEED };
const DESKTOP = { width: 1280, height: 900 };
const TABLET = { width: 768, height: 1000 };
const PHONE = { width: 360, height: 800 };
// Winter Stew's picture fails to load on purpose (stub-server.cjs): the 404 is expected
const opts = (more = {}) => ({ hash: '#/plan', login: 'alice', fixedTime: NOW, viewport: DESKTOP, ...more, stub: { ...STUB, ...(more.stub || {}) }, allowHttp: [404, ...(more.allowHttp || [])] });

const card = (page, id) => page.locator(`.plan-card[data-entry-id="${id}"]`);
const day = (page, d) => page.locator(`.plan-day[data-day="${d}"]`);
const idsOf = (page, d) => day(page, d).locator('.plan-card').evaluateAll((all) => all.map((x) => x.dataset.entryId));
const toast = (page, text) => page.locator('#toasts .toast', { hasText: text });
const writes = (stub, re = /^\/api\/meal-plan/) => stub.log.filter((r) => r.method !== 'GET' && re.test(r.path));
const lastWrite = (stub) => writes(stub).at(-1);
const settle = (page) => page.waitForTimeout(150);
const shown = (page) => page.locator('.plan-day').evaluateAll((all) => all.map((x) => x.dataset.day));
const rowTitles = (page) => page.locator('.plan-row-title').allTextContents();
/** Drag a card onto a day, just below its last card (the end of the day). */
async function dragToDay(page, id, d) {
  const y = await day(page, d).evaluate((sec) => {
    const cards = [...sec.querySelectorAll('.plan-card')];
    const top = sec.getBoundingClientRect().top;
    return cards.length ? cards.at(-1).getBoundingClientRect().bottom - top + 6 : 40;
  });
  await card(page, id).dragTo(day(page, d), { targetPosition: { x: 40, y } });
}
async function ready(page, title = 'This week') {
  await page.getByRole('heading', { name: title, level: 1 }).waitFor();
  await page.locator('.plan-week').waitFor();
}
async function cardMenu(page, id) {
  await card(page, id).locator('.plan-card-more').click();
  return page.getByRole('menu');
}
const menuItems = (page) => page.getByRole('menu').getByRole('menuitem').evaluateAll((all) => all.map((x) => x.textContent.trim()));
const revision = (stub, id) => stub.planState().entries.get(id).revision;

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

test('meal plan: no right to see it: not available; no right to change it: no Add and no card menus', () =>
  withPage(opts({ stub: { access: { levels: { meal_plan_read: 'admin', meal_plan_write: 'admin' } } } }), async ({ page }) => {
    await page.getByRole('heading', { name: 'Not available', level: 1 }).waitFor();
    assert.equal(await page.locator('.topbar .plan-link').isVisible(), false);
  }).then(() => withPage(opts({ stub: { access: { levels: { meal_plan_write: 'admin' } } } }), async ({ page }) => {
    await ready(page);
    assert.equal(await card(page, 'm1').isVisible(), true);
    assert.equal(await page.locator('.plan-add, .plan-add-head, .plan-card-more').count(), 0);
    assert.equal(await card(page, 'm1').getAttribute('draggable'), null);
    await page.evaluate(() => { location.hash = '#/r/stew-1'; });
    await page.getByRole('button', { name: 'More' }).first().click();
    assert.equal(await page.getByRole('menuitem', { name: 'Add to meal plan' }).count(), 0);
  })));

// ---- the week ---------------------------------------------------------------------------------------

test('two weeks at 1280px: two rows of seven columns with a label each, today marked, the days before it quieter, a card of every kind', () =>
  withPage(opts(), async ({ page }) => {
    await ready(page);
    // the head: the title of the first week; the dates and the recipes of both
    assert.equal(await page.locator('.plan-head .page-head .lead').textContent(), 'Mon 14 – Sun 27 December · 7 recipes');
    assert.deepEqual(await shown(page), [14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27].map(D));
    const boxes = await page.locator('.plan-day').evaluateAll((all) => all.map((x) => { const b = x.getBoundingClientRect(); return { top: Math.round(b.top), left: Math.round(b.left) }; }));
    assert.equal(new Set(boxes.slice(0, 7).map((b) => b.top)).size, 1, 'the first week is one row');
    assert.equal(new Set(boxes.slice(7).map((b) => b.top)).size, 1, 'the second week is one row');
    assert.ok(boxes[7].top > boxes[0].top, 'the second row is below the first');
    assert.deepEqual(boxes.slice(7).map((b) => b.left), boxes.slice(0, 7).map((b) => b.left), 'the same seven columns');
    // a label above each week: h2, the days h3
    assert.deepEqual(await rowTitles(page), ['This week · Mon 14 – Sun 20 December', 'Next week · Mon 21 – Sun 27 December']);
    assert.deepEqual(await page.getByRole('heading', { level: 2 }).allTextContents(), await rowTitles(page));
    assert.equal(await page.getByRole('heading', { level: 3 }).count(), 14);
    const label = await page.locator('.plan-row-title').nth(1).boundingBox();
    assert.ok(label.y + label.height <= boxes[7].top, 'the label is above its row');
    // two rows of lightly filled weeks fit a 900px tall window
    const last = await day(page, D(27)).boundingBox();
    assert.ok(last.y + last.height <= 900, `the second row ends at ${last.y + last.height}`);
    assert.ok((await page.locator('.plan-page').boundingBox()).width > 1100, 'the page is wider than the others');
    // today
    assert.match(await day(page, D(16)).getAttribute('class'), /is-today/);
    assert.equal(await day(page, D(16)).locator('.plan-today').textContent(), 'Today');
    assert.equal(await page.getByRole('link', { name: 'Today' }).getAttribute('aria-current'), 'date');
    for (const d of [14, 15]) assert.match(await day(page, D(d)).getAttribute('class'), /is-past/);
    assert.doesNotMatch(await day(page, D(17)).getAttribute('class'), /is-past/);
    // the cards
    assert.match(await card(page, 'm1').textContent(), /Winter Stew\s*5 servings/);
    assert.match(await card(page, 'm2').textContent(), /Shakshuka/);
    assert.match(await card(page, 'l1').textContent(), /^Leftovers\s*Winter Stew\s*from Mon(Open|$)/);
    assert.match(await card(page, 'l0').textContent(), /from Wed 9 December/);
    assert.match(await card(page, 'n1').textContent(), /Note\s*Eating out/);
    assert.match(await card(page, 'm6').textContent(), /Shepherd’s Pie\s*This recipe was deleted/);
    assert.equal(await card(page, 'm6').locator('a').count(), 0, 'a deleted recipe is not a link');
    assert.deepEqual(await idsOf(page, D(19)), ['m4', 'm5']);
    // Add sits at the foot of every column, named after its day
    assert.equal(await page.getByRole('button', { name: 'Add to Thursday 17' }).count(), 1);
    assert.match(await card(page, 'm7').textContent(), /Green Salad/);
    assert.doesNotMatch(await day(page, D(22)).getAttribute('class'), /is-past|is-today/);
  }));

test('Previous and Next step one week: the second week becomes the first; Today goes back', () =>
  withPage(opts(), async ({ page }) => {
    await ready(page);
    const lead = page.locator('.plan-head .page-head .lead');
    await page.getByRole('link', { name: 'Next week' }).click();
    await ready(page, 'Next week');
    assert.equal(await page.evaluate(() => location.hash), '#/plan/2026-12-21');
    assert.equal(await page.title(), 'Next week · Meal plan · Simmer');
    assert.deepEqual(await rowTitles(page), ['Next week · Mon 21 – Sun 27 December', 'Week of 28 December · Mon 28 December – Sun 3 January']);
    assert.deepEqual(await shown(page), ['2026-12-21', '2026-12-22', '2026-12-23', '2026-12-24', '2026-12-25', '2026-12-26', '2026-12-27',
      '2026-12-28', '2026-12-29', '2026-12-30', '2026-12-31', '2027-01-01', '2027-01-02', '2027-01-03']);
    assert.equal(await lead.textContent(), 'Mon 21 December – Sun 3 January · 1 recipe');
    // the card of the second row is in the first now
    assert.equal(await page.locator('.plan-row').first().locator('[data-entry-id="m7"]').count(), 1);
    assert.equal(await page.getByRole('link', { name: 'Today' }).getAttribute('aria-current'), null);
    await page.getByRole('link', { name: 'Previous week' }).click();
    await ready(page);
    await page.getByRole('link', { name: 'Previous week' }).click();
    await ready(page, 'Last week');
    // this week is the second row now: the days before today are quieter, today is marked
    assert.deepEqual(await rowTitles(page), ['Last week · Mon 7 – Sun 13 December', 'This week · Mon 14 – Sun 20 December']);
    assert.match(await card(page, 'm0').textContent(), /Lemon Rice/);
    assert.match(await day(page, D(16)).getAttribute('class'), /is-today/);
    assert.match(await card(page, 'l0').textContent(), /from Wed 9 December/);
    await page.getByRole('link', { name: 'Today' }).click();
    await ready(page);
    assert.equal(await page.evaluate(() => location.hash), '#/plan');
  }));

test('the week at 768px and 360px: a list of days; the days before today wait behind "Earlier this week"; no dragging', () =>
  withPage(opts({ viewport: TABLET }), async ({ page }) => {
    await ready(page);
    const lefts = await page.locator('.plan-day:visible').evaluateAll((all) => all.map((x) => Math.round(x.getBoundingClientRect().left)));
    assert.equal(new Set(lefts).size, 1, 'one column of days');
    assert.equal(await day(page, D(14)).isVisible(), false);
    assert.equal(await day(page, D(16)).isVisible(), true);
    assert.equal(await day(page, D(27)).isVisible(), true);
  }).then(() => withPage(opts({ viewport: PHONE }), async ({ page }) => {
    await ready(page);
    // one list that runs on through the second week, each week under its label
    const visible = await page.locator('.plan-day:visible').evaluateAll((all) => all.map((x) => [x.dataset.day, Math.round(x.getBoundingClientRect().left), Math.round(x.getBoundingClientRect().top)]));
    assert.deepEqual(visible.map((x) => x[0]), [16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27].map(D));
    assert.equal(new Set(visible.map((x) => x[1])).size, 1, 'one column of days');
    assert.ok(visible.every((x, i) => i === 0 || x[2] > visible[i - 1][2]), 'one under the other');
    const next = await page.locator('.plan-row-title').nth(1).boundingBox();
    assert.ok(next.y > (await day(page, D(20)).boundingBox()).y && next.y < (await day(page, D(21)).boundingBox()).y, 'the label of the second week is between the weeks');
    assert.equal(await day(page, D(14)).isVisible(), false);
    assert.equal(await day(page, D(15)).isVisible(), false);
    const earlier = page.getByRole('button', { name: 'Earlier this week (2 days)' });
    assert.equal(await earlier.getAttribute('aria-expanded'), 'false');
    await earlier.click();
    assert.equal(await day(page, D(14)).isVisible(), true);
    assert.equal(await day(page, D(21)).isVisible(), true, 'the second week stays');
    assert.equal(await page.getByRole('button', { name: 'Hide earlier days' }).getAttribute('aria-expanded'), 'true');
    // the day's Add is an icon in its head
    const add = page.getByRole('button', { name: 'Add to Thursday 17' });
    assert.equal(await add.count(), 1);
    assert.ok((await add.boundingBox()).width <= 48);
    assert.equal(await page.locator('.plan-card[draggable="true"]').count(), 0, 'no dragging on a phone');
    const { scrollWidth, clientWidth } = await page.evaluate(() => ({ scrollWidth: document.documentElement.scrollWidth, clientWidth: document.documentElement.clientWidth }));
    assert.ok(scrollWidth <= clientWidth, 'nothing wider than the screen');
  })));

test('a week that starts on Sunday', () =>
  withPage(opts({ stub: { mealPlan: { enabled: true, week_start: 'sunday' } } }), async ({ page }) => {
    await ready(page);
    const days = await page.locator('.plan-day').evaluateAll((all) => all.map((x) => x.dataset.day));
    assert.deepEqual(days, [13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26].map(D));
    assert.deepEqual(await rowTitles(page), ['This week · Sun 13 – Sat 19 December', 'Next week · Sun 20 – Sat 26 December']);
  }));

test('a card\'s menu has what fits its kind; a deleted recipe can only move or go', () =>
  withPage(opts(), async ({ page }) => {
    await ready(page);
    const expect = {
      m1: ['Open recipe', 'Cook', 'Change servings…', 'Move…', 'Leftovers on another day…', 'Remove'],
      l1: ['Open recipe', 'Move…', 'Remove'],
      n1: ['Edit note…', 'Move…', 'Remove'],
      m6: ['Move…', 'Remove'],
    };
    const names = { m1: 'Actions for Winter Stew', l1: 'Actions for leftovers of Winter Stew', n1: 'Actions for the note Eating out', m6: 'Actions for Shepherd’s Pie' };
    for (const [id, items] of Object.entries(expect)) {
      assert.equal(await card(page, id).locator('.plan-card-more').getAttribute('aria-label'), names[id]);
      await cardMenu(page, id);
      assert.deepEqual(await menuItems(page), items, id);
      await page.keyboard.press('Escape');
    }
  }));

test('a card\'s menu is all on screen and on top at every width: nothing of it is cut off or covered', () =>
  withPage(opts(), async ({ page }) => {
    for (const viewport of [DESKTOP, TABLET, PHONE]) {
      await page.setViewportSize(viewport);
      await page.reload();
      await ready(page);
      const fold = page.locator('.plan-earlier');
      if (await fold.isVisible()) await fold.click();
      // Monday (the first column), a day with two cards, Sunday (the last column), and in the second
      // row Tuesday and Sunday
      for (const id of ['m1', 'm4', 'm6', 'm7', 'n2']) {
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
        if (viewport === DESKTOP) {
          // the side it opens to: right of its button in the first four columns of a row, else left
          const [m, b] = [await page.getByRole('menu').boundingBox(), await card(page, id).locator('.plan-card-more').boundingBox()];
          const right = ['m1', 'm7'].includes(id);
          assert.ok(right ? m.x >= b.x - 4 : m.x + m.width <= b.x + b.width + 4, `${id} opens to the ${right ? 'right' : 'left'}`);
        }
        await page.keyboard.press('Escape');
      }
    }
  }));

test('a card opens the recipe as written, with a note of the planned servings that opens the Scale sheet at them', () =>
  withPage(opts(), async ({ page }) => {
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

test('"Build shopping list" asks for the first week on screen only, also after Next', () =>
  withPage(opts({ stub: { shopping: { enabled: true } } }), async ({ page, stub }) => {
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
    assert.deepEqual(await build(1), { from: D(14), to: D(20), restore: [] });
    await page.getByRole('link', { name: 'Next week' }).click();
    await ready(page, 'Next week');
    assert.deepEqual(await build(2), { from: D(21), to: D(27), restore: [] });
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

test('"Add to meal plan" on the recipe page: a day of the next two weeks, the servings, then a message that opens the plan', () =>
  withPage(opts({ hash: '#/r/stew-1', stub: { mealPlanSeed: { entries: [{ id: 'x1', day: D(16), recipe: 'shakshuka' }] } } }), async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Winter Stew', level: 1 }).waitFor();
    await page.getByRole('button', { name: 'More' }).first().click();
    const items = await menuItems(page);
    assert.deepEqual(items.slice(0, 2), ['Add to meal plan', 'Make a variation']);
    await page.getByRole('menuitem', { name: 'Add to meal plan' }).click();
    const dlg = page.getByRole('dialog', { name: 'Add to meal plan' });
    await dlg.waitFor();
    const radios = dlg.getByRole('radio');
    await radios.first().waitFor();
    assert.equal(await radios.count(), 14);
    // today has Shakshuka: the first free day is chosen
    assert.match(await dlg.locator('.plan-days-item').first().textContent(), /Wed 16.*Shakshuka/);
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
    assert.equal(await dlg.getByRole('radio').count(), 21, 'the two weeks on screen and the one after');
    assert.deepEqual((await dlg.locator('.plan-days-name').allTextContents()).slice(-2), ['Sat 2', 'Sun 3']);
    await dlg.getByRole('radio', { name: /^Sat 19/ }).check();
    const place = dlg.getByRole('combobox', { name: 'Place in the day' });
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
    const place = dlg.getByRole('combobox', { name: 'Place in the day' });
    assert.equal(await place.inputValue(), 'end', 'where it is now');
    // nothing changed: nothing is sent
    await dlg.getByRole('button', { name: 'Move', exact: true }).click();
    await dlg.waitFor({ state: 'detached' });
    assert.equal(writes(stub).length, 0);
    await cardMenu(page, 'm5');
    await page.getByRole('menuitem', { name: 'Move…' }).click();
    await page.getByRole('dialog', { name: 'Move Garlic Pasta' }).getByRole('combobox', { name: 'Place in the day' }).selectOption({ label: 'At the start' });
    await page.getByRole('dialog', { name: 'Move Garlic Pasta' }).getByRole('button', { name: 'Move', exact: true }).click();
    await waitForRequests(stub, 'PATCH', '/api/meal-plan/entries/m5');
    assert.deepEqual(lastWrite(stub).body, { day: D(19), before: 'm4', expected_revision: revision(stub, 'm5') - 1 });
    await settle(page);
    assert.deepEqual(await idsOf(page, D(19)), ['m5', 'm4']);
    // the focus is back on the card's menu
    assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Actions for Garlic Pasta');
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
    assert.equal(await page.locator('.is-drop-target, .plan-drop-line, .is-dragging, .plan-drag-picture').count(), 0, 'nothing of the drag is left');
  }));

test('dragging between the rows: a card of the first week onto a day of the second and back, the same PATCH', () =>
  // tall enough that both rows stay on screen while a card is dragged from one to the other
  withPage(opts({ viewport: { width: 1280, height: 1400 } }), async ({ page, stub }) => {
    await ready(page);
    // every day on screen takes a drop
    await dragToDay(page, 'm3', D(23));
    await waitForRequests(stub, 'PATCH', '/api/meal-plan/entries/m3');
    assert.deepEqual(lastWrite(stub).body, { day: D(23), expected_revision: 1 });
    await toast(page, 'Tomato Soup moved to Wednesday 23.').waitFor();
    await settle(page);
    assert.deepEqual(await idsOf(page, D(23)), ['m3']);
    assert.deepEqual(await idsOf(page, D(17)), []);
    // onto a day of the second week that has a card: after it
    await dragToDay(page, 'm2', D(22));
    await waitForRequests(stub, 'PATCH', '/api/meal-plan/entries/m2');
    assert.deepEqual(lastWrite(stub).body, { day: D(22), after: 'm7', expected_revision: 1 });
    await settle(page);
    assert.deepEqual(await idsOf(page, D(22)), ['m7', 'm2']);
    // and from the second row up into the first
    await dragToDay(page, 'm3', D(17));
    await waitForRequests(stub, 'PATCH', '/api/meal-plan/entries/m3', 2);
    assert.deepEqual(lastWrite(stub).body, { day: D(17), expected_revision: 2 });
    await settle(page);
    assert.deepEqual(await idsOf(page, D(17)), ['m3']);
    assert.equal(await page.locator('.is-drop-target, .plan-drop-line, .is-dragging, .plan-drag-picture').count(), 0, 'nothing of the drag is left');
  }));

test('a drag ended with Escape sends nothing and leaves nothing behind', () =>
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
  }));

test('leftovers: a meal cannot move after its leftovers and leftovers not before their meal; the server\'s refusal is shown', () =>
  withPage(opts({ allowHttp: [400] }), async ({ page, stub }) => {
    await ready(page);
    // the meal: no day after its leftovers (Tue 15) is offered, and the page says why
    await cardMenu(page, 'm1');
    await page.getByRole('menuitem', { name: 'Move…' }).click();
    let dlg = page.getByRole('dialog', { name: 'Move Winter Stew' });
    assert.match(await dlg.locator('.plan-rule').textContent(), /Its leftovers are on Tue 15 December\. To move it later, move the leftovers first\./);
    assert.deepEqual(await dlg.locator('.plan-days-name').allTextContents(), ['Mon 14', 'Tue 15']);
    await dlg.getByRole('button', { name: 'Cancel' }).click();
    // the leftovers: no day before their meal
    await cardMenu(page, 'l1');
    await page.getByRole('menuitem', { name: 'Move…' }).click();
    dlg = page.getByRole('dialog', { name: 'Move Winter Stew' });
    assert.match(await dlg.locator('.plan-rule').textContent(), /Leftovers cannot be before their meal, which is on Mon 14 December\./);
    assert.equal((await dlg.locator('.plan-days-name').allTextContents())[0], 'Mon 14');
    await dlg.getByRole('button', { name: 'Cancel' }).click();
    // leftovers of the meal in the week before: the dialog has every day of this week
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

// ---- removing, servings, notes ---------------------------------------------------------------------

test('Remove, then Undo brings the same entry back (POST .../restore)', () =>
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
  }));

test('Change servings… sends the servings; a stale revision says the plan changed', () =>
  withPage(opts({ allowHttp: [409] }), async ({ page, stub }) => {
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

test('a change made by someone else shows within a few seconds (GET /api/meal-plan/changes)', () =>
  withPage(opts(), async ({ page, stub }) => {
    await ready(page);
    await waitForRequests(stub, 'GET', '/api/meal-plan/changes');
    assert.ok(stub.log.find((r) => r.path === '/api/meal-plan/changes').query.since);
    stub.planEdit((s, { add }) => add({ id: 'z1', day: D(20), recipe: 'green-salad' }));
    await card(page, 'z1').waitFor({ timeout: 8000 });
    assert.match(await card(page, 'z1').textContent(), /Green Salad/);
  }));

// ---- settings ---------------------------------------------------------------------------------------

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
    assert.deepEqual(me.meal_plan, { enabled: true, week_start: 'sunday' });
    await page.locator('.topbar .plan-link').waitFor();
  }));
