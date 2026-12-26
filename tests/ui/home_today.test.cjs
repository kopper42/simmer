'use strict';
// The Today line on Home (docs/MEAL_PLAN.md 14.10, views/home-today.js): the setting off and on,
// today's recipes and leftovers between the title and the filters, a recipe opening at its planned
// servings, a ticked meal, a day without meals, a person without `meal_plan_read`, reading again when
// the page comes back to the front, the phone and the desktop width, and the switch in Settings.
// Also Home's Ask with the plan (14.6): the question carries the browser's day. Against the stub of
// tests/ui/lib/stub-meal-plan.cjs; the clock is fixed on Wednesday 16 December 2026.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { PLAN_ON } = require('./lib/stub-meal-plan.cjs');
after(closeBrowser);

const NOW = '2026-12-16T12:00:00';
const TODAY = '2026-12-16';
const SEED = { entries: [
  { id: 'm0', day: '2026-12-14', recipe: 'pancakes', servings: 4 },
  { id: 'm1', day: TODAY, recipe: 'tomato-soup', servings: 6 },
  { id: 'l1', day: TODAY, leftover_of: 'm0' },
  { id: 'n1', day: TODAY, note: 'Eating out' },
  { id: 'm2', day: '2026-12-17', recipe: 'lemon-rice' },
  { id: 's1', day: null, recipe: 'green-salad' },
] };
const ON = { ...PLAN_ON, home_today: true };
const DESKTOP = { width: 1280, height: 900 };
const PHONE = { width: 360, height: 800 };
// Winter Stew's picture on Home fails to load on purpose (stub-server.cjs): the 404 is expected
const opts = (more = {}) => ({ login: 'alice', fixedTime: NOW, viewport: DESKTOP, ...more, stub: { pictures: true, mealPlan: ON, mealPlanSeed: SEED, ...(more.stub || {}) }, allowHttp: [404] });

const line = (page) => page.locator('.home-today');
const meals = (page) => line(page).locator('.home-today-meal');
const planReads = (stub) => stub.log.filter((r) => r.method === 'GET' && r.path === '/api/meal-plan');
const homeReady = (page) => page.locator('.recipe-card').first().waitFor();

test('with the setting on: today\'s recipe and leftovers between the title and the filters, nothing else of the plan', () =>
  withPage(opts(), async ({ page, stub }) => {
    await meals(page).first().waitFor();
    // the browser's day, one day
    const r = planReads(stub).at(-1);
    assert.deepEqual([r.query.from, r.query.to], [TODAY, TODAY]);
    // between the title and the filters
    const order = await page.locator('.page.home').evaluate((p) => [...p.children].map((c) => c.className.split(' ')[0]));
    assert.ok(order.indexOf('page-head') < order.indexOf('home-today') && order.indexOf('home-today') < order.indexOf('home-filters'), order.join(' '));
    assert.equal(await line(page).getByRole('heading', { name: 'Today' }).count(), 1);
    assert.deepEqual(await meals(page).locator('.home-today-title').allTextContents(), ['Tomato Soup', 'Leftovers: Pancakes']);
    assert.deepEqual(await meals(page).locator('.home-today-meta').allTextContents(), ['6 servings', 'from Monday']);
    // pictures, no note, no shelf, no other day, no tick
    assert.equal(await meals(page).locator('.home-today-pic').count(), 2);
    const text = await line(page).textContent();
    for (const absent of ['Eating out', 'Green Salad', 'Lemon Rice']) assert.ok(!text.includes(absent), absent);
    assert.equal(await line(page).locator('button, input').count(), 0, 'no tick on Home');
    assert.equal(await line(page).getByRole('link', { name: 'Meal plan' }).getAttribute('href'), '#/plan');
    // the meals side by side at a desktop width
    const [a, b] = await meals(page).evaluateAll((all) => all.map((m) => m.getBoundingClientRect().top));
    assert.ok(Math.abs(a - b) < 4, `${a} ${b}`);
    // a recipe opens at its planned servings, as a card of the plan does
    await line(page).getByRole('link', { name: /Tomato Soup/ }).click();
    await page.getByRole('heading', { name: 'Tomato Soup', level: 1 }).waitFor();
    const scale = await page.evaluate(() => Object.keys(sessionStorage).filter((k) => k.startsWith('simmer-scale:')).map((k) => JSON.parse(sessionStorage.getItem(k))));
    assert.deepEqual(scale.map((s) => s.servings), [6]);
  }));

test('the setting off: no line and no read of the plan', () =>
  withPage(opts({ stub: { mealPlan: PLAN_ON } }), async ({ page, stub }) => {
    await homeReady(page);
    await page.waitForTimeout(200);
    assert.equal(await line(page).isVisible(), false);
    assert.equal(planReads(stub).length, 0);
  }));

test('a person without meal_plan_read, and the plan switched off: no line and no read', () =>
  withPage(opts({ stub: { access: { levels: { meal_plan_read: 'admin', meal_plan_write: 'admin' } } } }), async ({ page, stub }) => {
    await homeReady(page);
    await page.waitForTimeout(200);
    assert.equal(await line(page).isVisible(), false);
    assert.equal(planReads(stub).length, 0);
  }).then(() => withPage(opts({ stub: { mealPlan: { ...ON, enabled: false } } }), async ({ page, stub }) => {
    await homeReady(page);
    await page.waitForTimeout(200);
    assert.equal(await line(page).isVisible(), false);
    assert.equal(planReads(stub).length, 0);
  })));

test('a day with only a note, or nothing: no line, Home as without it', () =>
  withPage(opts({ stub: { mealPlanSeed: { entries: [{ id: 'n1', day: TODAY, note: 'Eating out' }, { id: 'm2', day: '2026-12-17', recipe: 'lemon-rice' }, { id: 's1', day: null, recipe: 'green-salad' }] } } }), async ({ page, stub }) => {
    await homeReady(page);
    await waitForRequests(stub, 'GET', '/api/meal-plan');
    await page.waitForTimeout(200);
    assert.equal(await line(page).isVisible(), false);
    assert.equal(await page.locator('.home-filters').isVisible(), true);
  }));

test('a ticked meal stays, quiet, with "cooked" or "eaten"', () =>
  withPage(opts({ stub: { mealPlanSeed: { entries: SEED.entries.map((e) => (e.id === 'm1' || e.id === 'l1' ? { ...e, done: true } : e)) } } }), async ({ page }) => {
    await meals(page).first().waitFor();
    assert.deepEqual(await meals(page).evaluateAll((all) => all.map((m) => m.classList.contains('is-done'))), [true, true]);
    assert.deepEqual(await meals(page).locator('.home-today-meta').allTextContents(), ['6 servings · cooked', 'from Monday · eaten']);
    // quiet: the title is no longer bold
    const weight = await meals(page).first().locator('.home-today-title').evaluate((t) => getComputedStyle(t).fontWeight);
    assert.equal(weight, '400');
  }));

test('the line is read again when the page comes back to the front', () =>
  withPage(opts({ stub: { mealPlanSeed: { entries: [{ id: 'n1', day: TODAY, note: 'Eating out' }] } } }), async ({ page, stub }) => {
    await homeReady(page);
    await waitForRequests(stub, 'GET', '/api/meal-plan');
    assert.equal(await line(page).isVisible(), false);
    stub.planEdit((s, { add }) => add({ id: 'z1', day: TODAY, recipe: 'green-salad' }));
    await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
    await meals(page).first().waitFor();
    assert.deepEqual(await meals(page).locator('.home-today-title').allTextContents(), ['Green Salad']);
    assert.equal(planReads(stub).length, 2);
  }));

test('on a phone the meals stack below "Today", with "Meal plan" beside it; nothing overflows', () =>
  withPage(opts({ viewport: PHONE, context: { hasTouch: true } }), async ({ page }) => {
    await meals(page).first().waitFor();
    const box = (l) => l.evaluate((e) => { const r = e.getBoundingClientRect(); return { top: r.top, bottom: r.bottom, left: r.left, right: r.right }; });
    const head = await box(line(page).locator('.home-today-head'));
    const plan = await box(line(page).getByRole('link', { name: 'Meal plan' }));
    const [one, two] = await meals(page).evaluateAll((all) => all.map((m) => { const r = m.getBoundingClientRect(); return { top: r.top, bottom: r.bottom }; }));
    assert.ok(Math.abs(head.top - plan.top) < 12, 'Meal plan on the line of Today');
    assert.ok(one.top >= head.bottom - 1 && two.top >= one.bottom - 1, 'stacked below Today');
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth));
  }));

test('Settings: the switch for the Today line, shown while the plan is on; GET /api/me follows', () =>
  withPage({ login: 'admin', hash: '#/settings/meal-plan', stub: { accounts: [{ name: 'admin', password: 'adminpass', role: 'admin' }], mealPlan: PLAN_ON } }, async ({ page, stub }) => {
    const r = page.getByRole('region', { name: 'Meal plan', exact: true });
    await r.waitFor();
    const sw = r.getByRole('checkbox', { name: 'Today\'s meals on Home' }).or(r.getByRole('switch', { name: 'Today\'s meals on Home' }));
    assert.equal(await sw.isVisible(), true);
    assert.equal(await sw.isChecked(), false);
    await sw.check();
    await r.getByRole('button', { name: 'Save', exact: true }).click();
    await waitForRequests(stub, 'PUT', '/api/settings');
    assert.deepEqual(stub.log.filter((x) => x.method === 'PUT' && x.path === '/api/settings').at(-1).body.set, { 'meal_plan.home_today': true });
    const me = await page.evaluate(() => fetch('/api/me').then((x) => x.json()));
    assert.equal(me.meal_plan.home_today, true);
    // hidden while the plan is off
    await r.getByRole('checkbox', { name: 'Meal plan', exact: true }).or(r.getByRole('switch', { name: 'Meal plan', exact: true })).uncheck();
    assert.equal(await sw.isVisible(), false);
  }));

test('Ask on Home sends the browser\'s day and says that it sees the plan', () =>
  withPage(opts({ stub: { mealPlan: PLAN_ON } }), async ({ page, stub }) => {
    await page.locator('.home-ask').click();
    const sheet = page.getByRole('dialog', { name: 'Ask a question' });
    await sheet.getByText('It sees the meal plan, not your recipes.', { exact: false }).waitFor();
    await sheet.getByRole('textbox', { name: 'Your question' }).fill('What is for dinner on Thursday?');
    await sheet.getByRole('button', { name: 'Ask', exact: true }).click();
    await waitForRequests(stub, 'POST', '/api/ask');
    const body = stub.log.filter((x) => x.method === 'POST' && x.path === '/api/ask').at(-1).body;
    assert.deepEqual(body, { question: 'What is for dinner on Thursday?', history: [], today: TODAY });
  }).then(() => withPage(opts({ stub: { mealPlan: { ...PLAN_ON, enabled: false } } }), async ({ page, stub }) => {
    // the plan off: the old words, and no day
    await page.locator('.home-ask').click();
    const sheet = page.getByRole('dialog', { name: 'Ask a question' });
    await sheet.getByText('It does not see your recipes.', { exact: false }).waitFor();
    await sheet.getByRole('textbox', { name: 'Your question' }).fill('How long do I rest dough?');
    await sheet.getByRole('button', { name: 'Ask', exact: true }).click();
    await waitForRequests(stub, 'POST', '/api/ask');
    assert.deepEqual(stub.log.filter((x) => x.method === 'POST' && x.path === '/api/ask').at(-1).body, { question: 'How long do I rest dough?', history: [] });
  })));
