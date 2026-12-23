'use strict';
// The shopping list from the meal plan (docs/MEAL_PLAN.md sections 2.5 and 5, docs/SHOPPING_API.md
// "From the meal plan"): "Build shopping list" on the week, the build dialog of
// views/shopping-add.js (the range, the list picker, a first build, an Update with a recipe that
// left, one rescaled and one new, recipes that stay off added again, a build that changes nothing,
// a range that is too long), the day of a plan's recipe on the list page and the grouping by day,
// and the journey: plan a recipe from its page, build the list, see the day on the list. Against
// tests/ui/lib/stub-meal-plan.cjs and stub-shopping.cjs; the clock is fixed on Wednesday 16
// December 2026, so the week on screen is Mon 14 to Sun 20.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { PLAN_ON } = require('./lib/stub-meal-plan.cjs');
const { ON } = require('./lib/stub-shopping.cjs');
after(closeBrowser);

const NOW = '2026-12-16T12:00:00';
const D = (n) => `2026-12-${String(n).padStart(2, '0')}`;
const PASTA = '4380bdd6-9afa-53d0-b469-947a22366a98';
const ENTRIES = [
  { id: 'm1', day: D(14), recipe: 'winter-stew', servings: 6 },
  { id: 'l1', day: D(15), leftover_of: 'm1' },
  { id: 'm2', day: D(16), recipe: 'shakshuka' },
  { id: 'm3', day: D(17), recipe: 'tomato-soup' },
  { id: 'n1', day: D(18), note: 'Eating out' },
  { id: 'm4', day: D(19), recipe: 'pancakes', servings: 4 },
  { id: 'm5', day: D(19), recipe: 'garlic-pasta', servings: 2 },
];
// the lines each recipe offers: onions of the stew and the shakshuka ask a question; salt is a staple
const OFFERS = {
  'winter-stew': [{ name: 'beef', amount: 800, unit: 'g' }, { name: 'carrots', amount: 4 }, { name: 'onions', food_key: 'onion', amount: 2 }, { name: 'kosher salt', amount: 1, unit: 'tsp' }],
  shakshuka: [{ name: 'eggs', amount: 4 }, { name: 'onions', food_key: 'onion', amount: 1, unit: 'cup', suggestion: { text: '3 onions', source: 'ai' } }],
  'tomato-soup': [{ name: 'tomatoes', amount: 800, unit: 'g' }, { name: 'heavy cream', amount: 200, unit: 'ml' }],
  pancakes: [{ name: 'flour', amount: 300, unit: 'g' }, { name: 'milk', amount: 500, unit: 'ml' }, { name: 'eggs', amount: 2 }],
  'garlic-pasta': [{ name: 'spaghetti', amount: 200, unit: 'g' }, { name: 'garlic', amount: 3, unit: 'cloves' }],
};
const LISTS = [
  { id: 'groceries', name: 'Groceries', is_default: true, items: [{ id: 'towels', name: 'paper towels', food_key: null, aisle: 'Household' }] },
  { id: 'costco', name: 'Costco run', items: [] },
];
const STUB = { pictures: true, mealPlan: PLAN_ON, mealPlanSeed: { entries: ENTRIES }, shopping: ON, shoppingSeed: { offers: OFFERS, lists: LISTS } };
const DESKTOP = { width: 1280, height: 900 };
const PHONE = { width: 360, height: 800 };
// Winter Stew's picture fails to load on purpose (stub-server.cjs): the 404 is expected
const opts = (more = {}) => ({ hash: '#/plan', login: 'alice', fixedTime: NOW, viewport: DESKTOP, ...more, stub: { ...STUB, ...(more.stub || {}) }, allowHttp: [404, ...(more.allowHttp || [])] });

const dlg = (page) => page.getByRole('dialog', { name: 'Shopping list from the plan' });
const row = (page, id) => dlg(page).locator(`.shop-plan-row[data-entry-id="${id}"]`);
const previews = (stub) => stub.log.filter((r) => r.method === 'POST' && /\/preview$/.test(r.path));
const commits = (stub) => stub.log.filter((r) => r.method === 'POST' && /\/lists\/[^/]+\/recipes$/.test(r.path));
const toast = (page, text) => page.locator('#toasts .toast', { hasText: text });
const listRecipes = (stub, list = 'groceries') => stub.shopState().recipes.get(list) || [];

async function ready(page) {
  await page.getByRole('heading', { name: 'This week', level: 1 }).waitFor();
  await page.locator('.plan-week').waitFor();
}
/** The dialog's preview is in and not being updated. */
async function idle(page) {
  await dlg(page).locator('.shop-plan-entries').waitFor();
  await page.waitForFunction(() => !document.querySelector('.shop-add-lines.is-updating'));
}
async function openBuild(page) {
  await ready(page);
  await page.getByRole('button', { name: 'Build shopping list' }).click();
  await dlg(page).waitFor();
  await idle(page);
}
/** The badge or "Add again" and the note of each row, by entry id. */
const rows = (page) => dlg(page).locator('.shop-plan-row').evaluateAll((all) => all.map((x) => [x.dataset.entryId, x.dataset.action,
  (x.querySelector('.shop-plan-badge, .shop-plan-again') || {}).textContent || '', (x.querySelector('.shop-plan-note') || {}).textContent || '']));
/** A date field of the dialog ("From the plan" is a region's name, so the label is matched exactly). */
const dateField = (page, name) => dlg(page).getByLabel(name, { exact: true });
/** Build the week once through the dialog (the first build). */
async function buildOnce(page, stub) {
  await openBuild(page);
  await dlg(page).getByRole('button', { name: 'Update the list' }).click();
  await toast(page, 'Groceries is updated').waitFor();
  await page.locator('#toasts .toast button[aria-label="Dismiss"], #toasts .toast .toast-close').first().click().catch(() => {});
  assert.equal(listRecipes(stub).length, 5);
}

// ---- the button ------------------------------------------------------------------------------------

test('"Build shopping list" shows in the week\'s head only with shopping lists on and shopping_write', () =>
  withPage(opts(), async ({ page }) => {
    await ready(page);
    const b = page.getByRole('button', { name: 'Build shopping list' });
    await b.waitFor();
    // after the week's links, as the primary button
    assert.equal(await page.locator('.plan-tools > :last-child').getAttribute('class').then((c) => /plan-build/.test(c) && /btn-primary/.test(c)), true);
  }).then(() => withPage(opts({ stub: { shopping: { enabled: false } } }), async ({ page }) => {
    await ready(page);
    assert.equal(await page.getByRole('button', { name: 'Build shopping list' }).count(), 0, 'lists off');
  })).then(() => withPage(opts({ stub: { access: { levels: { shopping_write: 'admin' } } } }), async ({ page }) => {
    await ready(page);
    assert.equal(await page.getByRole('button', { name: 'Build shopping list' }).count(), 0, 'shopping_read only');
  })));

// ---- the dialog --------------------------------------------------------------------------------------

test('the dialog: the week on screen, every entry of the days, the default list first, the questions and every line', () =>
  withPage(opts(), async ({ page, stub }) => {
    await openBuild(page);
    const d = dlg(page);
    assert.equal(await d.locator('.shop-plan-range-text').textContent(), 'Mon 14 – Sun 20 December');
    const choices = await d.getByRole('radiogroup', { name: 'Days' }).getByRole('radio').allTextContents();
    assert.deepEqual(choices, ['This week', 'From today', 'Next 7 days', 'Dates…']);
    assert.equal(await d.getByRole('radio', { name: 'This week' }).getAttribute('aria-checked'), 'true');
    // the focus starts on the range
    assert.equal(await page.evaluate(() => document.activeElement.textContent), 'This week');
    // the request: the days, nothing restored
    assert.deepEqual(previews(stub)[0].body, { plan: { from: D(14), to: D(20), restore: [] } });
    // the list: the default first, the picker holds the others
    const picker = d.getByRole('combobox', { name: 'Adds to' });
    assert.deepEqual(await picker.locator('option').allTextContents(), ['Groceries (default)', 'Costco run']);
    assert.equal(await picker.isEnabled(), true);
    // every entry of the days in its place; leftovers and the note add nothing
    assert.deepEqual(await rows(page), [
      ['m1', 'add', 'new', ''], ['l1', 'leftover', 'nothing to buy', ''], ['m2', 'add', 'new', ''], ['m3', 'add', 'new', ''],
      ['n1', 'note', 'nothing to buy', ''], ['m4', 'add', 'new', ''], ['m5', 'add', 'new', ''],
    ]);
    assert.match(await row(page, 'm1').textContent(), /^Mon 14Winter Stew 6 servings/);
    assert.match(await row(page, 'l1').textContent(), /Leftovers of Winter Stew/);
    assert.match(await row(page, 'n1').textContent(), /Eating out/);
    assert.match(await d.locator('.shop-plan-entries h3').textContent(), /From the plan · 5 recipes, 1 day of leftovers, 1 note/);
    // what changes: lines added, a staple left out, lines by hand stay
    const sum = d.locator('.shop-plan-summary');
    assert.match(await sum.locator('h3').textContent(), /What changes on Groceries/);
    assert.match(await sum.textContent(), /12 lines added/);
    assert.match(await sum.textContent(), /1 staple left out/);
    assert.match(await sum.textContent(), /1 line added by hand and the ticked lines stay as they are/);
    // the question about the onions, its suggestion chosen
    const q = d.locator('.shop-plan-questions');
    assert.equal(await q.locator('h3').textContent(), 'One question');
    assert.equal(await q.getByRole('radio', { name: /Use “3 onions”/ }).isChecked(), true);
    // every line by aisle, behind "Show every line"
    const every = d.getByRole('button', { name: 'Show every line' });
    assert.equal(await every.getAttribute('aria-expanded'), 'false');
    assert.equal(await d.locator('.shop-plan-every-lines').isVisible(), false);
    await every.click();
    assert.equal(await d.getByRole('button', { name: 'Hide the lines' }).getAttribute('aria-expanded'), 'true');
    const aisles = await d.locator('.shop-plan-aisle h4').allTextContents();
    assert.ok(aisles.includes('Produce') && aisles.at(-1) === 'Other', JSON.stringify(aisles));
    const garlic = d.locator('.shop-add-item', { hasText: /cloves garlic/ });
    assert.match(await garlic.textContent(), /1\.5 cloves garlic.*Garlic Pasta/);
    // the staple, left out, can be added back
    assert.equal(await d.locator('.shop-add-staples').getByRole('button', { name: 'Add kosher salt (1 tsp) back' }).count(), 1);
    assert.equal(await d.getByRole('button', { name: 'Update the list' }).isEnabled(), true);
  }));

test('a first build: Update sends the preview\'s token, the answers and the line choices; the toast names what was added', () =>
  withPage(opts(), async ({ page, stub }) => {
    await openBuild(page);
    const d = dlg(page);
    // leave out the beef
    await d.getByRole('button', { name: 'Show every line' }).click();
    await d.locator('.shop-add-item', { hasText: 'beef' }).getByRole('checkbox').uncheck();
    await d.getByRole('button', { name: 'Update the list' }).click();
    await waitForRequests(stub, 'POST', '/api/shopping/lists/groceries/recipes');
    const c = commits(stub)[0];
    const p = previews(stub).at(-1);
    assert.deepEqual(c.body.plan, { from: D(14), to: D(20), restore: [] });
    assert.ok(c.body.preview_token && c.body.preview_token.startsWith('sp1.'));
    assert.deepEqual(c.body.answers, { q1: { use: 'suggestion' } });
    assert.deepEqual(c.body.exclude, ['r0-l1']);
    assert.deepEqual(c.body.include, []);
    assert.deepEqual(c.body.learned, { aisles: [], conversions: [] });
    assert.equal(c.body.recipes, undefined);
    assert.ok(c.headers['idempotency-key'], 'an Idempotency-Key');
    // the first preview goes to the default list while the lists are read
    assert.match(p.path, /\/lists\/(default|groceries)\/preview$/);
    await toast(page, 'Groceries is updated: 5 recipes added.').getByRole('button', { name: 'Show list' }).waitFor();
    assert.equal(await dlg(page).count(), 0);
    // on the list: each entry is a recipe of its own, with its day
    assert.deepEqual(listRecipes(stub).map((r) => [r.recipe_title, r.plan_entry_id, r.plan_day]), [
      ['Winter Stew', 'm1', D(14)], ['Shakshuka', 'm2', D(16)], ['Tomato Soup', 'm3', D(17)], ['Pancakes', 'm4', D(19)], ['Garlic Pasta', 'm5', D(19)]]);
    assert.equal([...stub.shopState().items.values()].some((i) => i.name === 'beef'), false);
    // the focus is back on the button
    assert.equal(await page.evaluate(() => document.activeElement.textContent.trim()), 'Build shopping list');
  }));

test('the list picker: another list gets its own preview and the build', () =>
  withPage(opts(), async ({ page, stub }) => {
    await openBuild(page);
    const d = dlg(page);
    await d.getByRole('combobox', { name: 'Adds to' }).selectOption('costco');
    await page.waitForFunction(() => document.querySelector('.shop-plan-summary h3')?.textContent.includes('Costco run'));
    await idle(page);
    assert.ok(previews(stub).at(-1).path.endsWith('/lists/costco/preview'));
    await d.getByRole('button', { name: 'Update the list' }).click();
    await toast(page, 'Costco run is updated: 5 recipes added.').waitFor();
    assert.ok(commits(stub)[0].path.endsWith('/lists/costco/recipes'));
    assert.equal(listRecipes(stub, 'costco').length, 5);
    assert.equal(listRecipes(stub, 'groceries').length, 0);
  }));

test('the range: from today, the next 7 days and two dates each ask for their days', () =>
  withPage(opts(), async ({ page, stub }) => {
    await openBuild(page);
    const d = dlg(page);
    await d.getByRole('radio', { name: 'From today' }).click();
    await page.waitForFunction(() => document.querySelector('.shop-plan-range-text').textContent === 'Wed 16 – Sun 20 December');
    await idle(page);
    assert.deepEqual(previews(stub).at(-1).body.plan, { from: D(16), to: D(20), restore: [] });
    assert.deepEqual((await rows(page)).map((r) => r[0]), ['m2', 'm3', 'n1', 'm4', 'm5']);
    // the arrow keys move along the choices
    await page.keyboard.press('ArrowRight');
    await page.waitForFunction(() => document.querySelector('.shop-plan-range-text').textContent === 'Wed 16 – Tue 22 December');
    await idle(page);
    assert.deepEqual(previews(stub).at(-1).body.plan, { from: D(16), to: D(22), restore: [] });
    await d.getByRole('radio', { name: 'Dates…' }).click();
    await dateField(page, 'From').fill(D(19));
    await dateField(page, 'To').fill(D(19));
    await page.waitForFunction(() => document.querySelector('.shop-plan-range-text').textContent === 'Sat 19 December');
    await idle(page);
    assert.deepEqual(previews(stub).at(-1).body.plan, { from: D(19), to: D(19), restore: [] });
    assert.deepEqual((await rows(page)).map((r) => r[0]), ['m4', 'm5']);
    // a last day before the first is said at the field and asks nothing
    const n = previews(stub).length;
    await dateField(page, 'To').fill(D(17));
    await d.locator('.field-error', { hasText: 'The last day is before the first.' }).waitFor();
    await page.waitForTimeout(400);
    assert.equal(previews(stub).length, n);
  }));

test('a range that is too long: over 31 days is said before asking; over 60 recipes the server\'s answer is said', () =>
  withPage(opts({ allowHttp: [400] }), async ({ page, stub }) => {
    await openBuild(page);
    const d = dlg(page);
    await d.getByRole('radio', { name: 'Dates…' }).click();
    await idle(page);
    const n = previews(stub).length;
    await dateField(page, 'From').fill(D(1));
    await dateField(page, 'To').fill('2027-01-10');
    const note = d.locator('.shop-add-lines .banner', { hasText: 'Too many days at once' });
    await note.waitFor();
    assert.match(await note.textContent(), /at most 31 days of the plan, and these are 41\. Choose fewer days\./);
    assert.equal(previews(stub).length, n, 'nothing asked');
    assert.equal(await d.getByRole('button', { name: 'Update the list' }).isDisabled(), true);
    // the server counts the recipes: 400 too_many_recipes
    stub.override('POST', '/api/shopping/lists/groceries/preview', 400, { error: { code: 'bad_request', message: 'a shopping list is built from at most 60 planned recipes; these days hold 64', reason: 'too_many_recipes', recipes: 64, limit: 60 } });
    await dateField(page, 'To').fill(D(31));
    await page.waitForFunction(() => /these days hold 64/.test(document.querySelector('.shop-add-lines .banner')?.textContent || ''));
    assert.match(await d.locator('.shop-add-lines .banner').textContent(), /at most 60 planned recipes, and these days hold 64\. Choose fewer days\./);
    assert.equal(await d.getByRole('button', { name: 'Update the list' }).isDisabled(), true);
    assert.equal(await d.getByRole('button', { name: 'Try again' }).count(), 0);
  }));

// ---- Update ----------------------------------------------------------------------------------------------

test('Update: a recipe that left the plan comes off with its lines, one rescaled, one new; one moved out of the days, partly bought, stays', () =>
  withPage(opts(), async ({ page, stub }) => {
    await buildOnce(page, stub);
    const lr = (id) => listRecipes(stub).find((r) => r.plan_entry_id === id);
    // tick the shakshuka's eggs line? (eggs are shared with the pancakes): tick the stew's beef
    stub.shopEdit('groceries', (s) => { const beef = [...s.items.values()].find((i) => i.name === 'beef'); beef.checked = true; beef.checked_at = '2026-12-15T10:00:00Z'; beef.bought_text = beef.amount_text; });
    stub.planEdit((s, h) => {
      s.entries.get('m4').removed_at = '2026-12-16T11:00:00Z';     // the pancakes: no longer planned
      const p = s.entries.get('m5'); p.servings = 4; p.factor = 1; // the pasta: 2 → 4 servings
      s.entries.get('m1').day = D(21);                              // the stew: moved to next Monday, beef bought
      s.entries.get('l1').removed_at = '2026-12-16T11:00:00Z';
      h.add({ id: 'm7', day: D(20), recipe: 'tomato-soup', servings: 2 }); // new on Sunday
    });
    await page.getByRole('button', { name: 'Build shopping list' }).click();
    await idle(page);
    // a recipe whose entry left the days sits at the day the list has for it
    assert.deepEqual(await rows(page), [
      ['m1', 'keep', 'stays', 'moved to Mon 21 Dec, partly bought, so it stays on the list'],
      ['m2', 'keep', 'on the list', ''], ['m3', 'keep', 'on the list', ''], ['n1', 'note', 'nothing to buy', ''],
      ['m5', 'rescale', 'servings change', ''], ['m4', 'remove', 'comes off', 'no longer planned'], ['m7', 'add', 'new', ''],
    ]);
    assert.match(await row(page, 'm5').textContent(), /Garlic Pasta 4 servings/);
    // the rows of recipes that left the days show the day the list had
    assert.match(await row(page, 'm4').locator('.shop-plan-day').textContent(), /Sat 19/);
    assert.match(await row(page, 'm4').getAttribute('class'), /is-struck/);
    // the lines that go or change
    const removes = await dlg(page).locator('.shop-plan-removes li').allTextContents();
    assert.ok(removes.some((t) => /300 g flour.*goes/.test(t)), JSON.stringify(removes));
    assert.ok(removes.some((t) => /100 g spaghetti.*200 g spaghetti/.test(t)), JSON.stringify(removes));
    assert.match(await dlg(page).locator('.shop-plan-summary').textContent(), /2 lines go, 3 change/);
    await dlg(page).getByRole('button', { name: 'Update the list' }).click();
    await toast(page, 'Groceries is updated: 1 recipe added, 1 recipe taken off, 1 recipe with new servings.').waitFor();
    const c = commits(stub).at(-1);
    assert.deepEqual(c.body.plan, { from: D(14), to: D(20), restore: [] });
    assert.equal(lr('m4'), undefined);
    assert.equal(lr('m5').servings, 4);
    assert.equal(lr('m7').plan_day, D(20));
    assert.equal(lr('m1').plan_day, D(21), 'the stew follows its new day');
    assert.equal([...stub.shopState().items.values()].some((i) => i.name === 'flour' && !i.gone), false);
  }));

test('recipes that stay off: one taken off the list by hand, one bought and cleared, each added again with its tick box', () =>
  withPage(opts({ hash: '#/shopping' }), async ({ page, stub }) => {
    // build the week, then take the shakshuka off by hand and buy and clear the soup
    await page.evaluate(() => { location.hash = '#/plan'; });
    await buildOnce(page, stub);
    await page.evaluate(() => { location.hash = '#/shopping'; });
    const shak = page.locator('.shop-recipe', { hasText: 'Shakshuka' });
    await shak.getByRole('button', { name: 'Actions for Shakshuka' }).click();
    await page.getByRole('menuitem', { name: 'Remove from the list…' }).click();
    await page.getByRole('dialog').getByRole('button', { name: 'Remove' }).click();
    await toast(page, '“Shakshuka” is off the list.').waitFor();
    for (const name of ['tomatoes', 'heavy cream']) await page.locator('.shop-line', { hasText: name }).getByRole('checkbox').check();
    await page.waitForTimeout(300);
    await page.getByRole('button', { name: /^Clear/ }).click();
    await page.getByRole('dialog').getByRole('button', { name: /^Clear/ }).click();
    await page.locator('.shop-recipe', { hasText: 'Tomato Soup' }).waitFor({ state: 'detached' });
    // the build says so, and each can come back
    await page.evaluate(() => { location.hash = '#/plan'; });
    await openBuild(page);
    const r = await rows(page);
    assert.deepEqual(r.filter((x) => ['m2', 'm3'].includes(x[0])), [
      ['m2', 'declined', 'Add again', 'taken off the list by hand, so it stays off'],
      ['m3', 'declined', 'Add again', 'bought or cleared, so it stays off'],
    ]);
    assert.match(await dlg(page).locator('.shop-plan-hint').textContent(), /adds the whole recipe/);
    // nothing else changes: nothing to update
    await dlg(page).getByRole('status').filter({ hasText: 'Nothing to update' }).waitFor();
    assert.equal(await dlg(page).getByRole('button', { name: 'Update the list' }).isDisabled(), true);
    await dlg(page).getByRole('checkbox', { name: 'Add again: Shakshuka' }).check();
    await page.waitForFunction(() => document.querySelector('.shop-plan-row[data-entry-id="m2"]')?.dataset.action === 'add');
    await idle(page);
    assert.deepEqual(previews(stub).at(-1).body.plan.restore, ['m2']);
    assert.equal(await dlg(page).getByRole('checkbox', { name: 'Add again: Shakshuka' }).isChecked(), true);
    assert.equal(await page.evaluate(() => document.activeElement.dataset.fkey), 'restore:m2');
    await dlg(page).getByRole('checkbox', { name: 'Add again: Tomato Soup' }).check();
    await page.waitForFunction(() => document.querySelector('.shop-plan-row[data-entry-id="m3"]')?.dataset.action === 'add');
    await idle(page);
    await dlg(page).getByRole('button', { name: 'Update the list' }).click();
    await toast(page, 'Groceries is updated: 2 recipes added.').waitFor();
    assert.deepEqual(commits(stub).at(-1).body.plan.restore, ['m2', 'm3']);
    assert.equal(stub.shopState().declined.get('groceries').size, 0);
    assert.ok(listRecipes(stub).some((x) => x.plan_entry_id === 'm2') && listRecipes(stub).some((x) => x.plan_entry_id === 'm3'));
  }));

test('a build that changes nothing says so, and Update stays off', () =>
  withPage(opts(), async ({ page, stub }) => {
    await buildOnce(page, stub);
    await page.getByRole('button', { name: 'Build shopping list' }).click();
    await idle(page);
    assert.deepEqual((await rows(page)).filter((x) => x[1] === 'keep').map((x) => x[2]), Array(5).fill('on the list'));
    const note = dlg(page).locator('.banner', { hasText: 'Nothing to update' });
    await note.waitFor();
    assert.match(await note.textContent(), /Groceries already has these days as they are planned\./);
    assert.equal(await dlg(page).getByRole('button', { name: 'Update the list' }).isDisabled(), true);
    assert.equal(await dlg(page).locator('.shop-plan-summary').count(), 0);
  }));

test('the list changed between preview and Update: the fresh preview is shown with a notice', () =>
  withPage(opts({ allowHttp: [409] }), async ({ page, stub }) => {
    await openBuild(page);
    stub.shopExpirePreviews(1);
    await dlg(page).getByRole('button', { name: 'Update the list' }).click();
    const b = dlg(page).locator('.banner', { hasText: 'The list or the plan changed meanwhile' });
    await b.waitFor();
    assert.equal(await page.evaluate(() => document.activeElement.classList.contains('banner')), true);
    await dlg(page).getByRole('button', { name: 'Update the list' }).click();
    await toast(page, 'Groceries is updated: 5 recipes added.').waitFor();
  }));

// ---- the list page ------------------------------------------------------------------------------------

const PLANNED = { lists: [{ id: 'groceries', name: 'Groceries', is_default: true,
  recipes: [
    { id: 'lr-pasta', recipe_id: PASTA, recipe_title: 'Garlic Pasta', servings: 4, base_servings: 4, scale_factor: 1, plan_entry_id: 'm5', plan_day: D(19), item_ids: ['spaghetti', 'garlic'] },
    { id: 'lr-stew', recipe_id: 'stew-1', recipe_title: 'Winter Stew', servings: 6, base_servings: 6, scale_factor: 1, plan_entry_id: 'm1', plan_day: D(14), item_ids: ['beef', 'onions'] },
    { id: 'lr-pie', recipe_id: 'gone-1', recipe_title: 'Shepherd’s Pie', recipe_exists: false, servings: 6, base_servings: 6, scale_factor: 1, plan_entry_id: 'm6', plan_day: D(19), item_ids: ['carrots', 'onions'] },
    { id: 'lr-soup', recipe_id: 'soup-1', recipe_title: 'Tomato Soup', servings: 4, base_servings: 4, scale_factor: 1, item_ids: ['tomatoes'] },
  ],
  items: [
    { id: 'spaghetti', name: 'spaghetti', amount_text: '200 g', sources: [{ kind: 'recipe', list_recipe_id: 'lr-pasta', recipe_title: 'Garlic Pasta', amount_text: '200 g' }] },
    { id: 'garlic', name: 'garlic', amount_text: '3 cloves', sources: [{ kind: 'recipe', list_recipe_id: 'lr-pasta', recipe_title: 'Garlic Pasta', amount_text: '3 cloves' }] },
    { id: 'beef', name: 'beef', amount_text: '800 g', sources: [{ kind: 'recipe', list_recipe_id: 'lr-stew', recipe_title: 'Winter Stew', amount_text: '800 g' }] },
    { id: 'carrots', name: 'carrots', amount_text: '4', sources: [{ kind: 'recipe', list_recipe_id: 'lr-pie', recipe_title: 'Shepherd’s Pie', amount_text: '4' }] },
    { id: 'onions', name: 'onions', amount_text: '3', sources: [{ kind: 'recipe', list_recipe_id: 'lr-stew', recipe_title: 'Winter Stew', amount_text: '2' }, { kind: 'recipe', list_recipe_id: 'lr-pie', recipe_title: 'Shepherd’s Pie', amount_text: '1' }] },
    { id: 'tomatoes', name: 'tomatoes', amount_text: '800 g', sources: [{ kind: 'recipe', list_recipe_id: 'lr-soup', recipe_title: 'Tomato Soup', amount_text: '800 g' }] },
  ] }] };

test('the list page: a recipe from the plan carries its day; by recipe, the plan\'s recipes come by day, then the others', () =>
  withPage({ hash: '#/shopping', login: 'alice', fixedTime: NOW, viewport: DESKTOP, stub: { shopping: ON, shoppingSeed: PLANNED } }, async ({ page }) => {
    const side = page.locator('.shop-recipes');
    await side.locator('.shop-recipe').first().waitFor();
    const days = await side.locator('.shop-recipe').evaluateAll((all) => all.map((x) => [x.querySelector('.shop-recipe-title').textContent, (x.querySelector('.shop-plan-day-tag') || {}).textContent || null]));
    assert.deepEqual(days, [['Winter Stew', 'Mon 14 Dec, '], ['Garlic Pasta', 'Sat 19 Dec, '], ['Shepherd’s Pie', 'Sat 19 Dec, '], ['Tomato Soup', null]]);
    // by recipe: Mon 14 stew, then Sat 19 in the order added, then the soup; onions of two recipes without a day
    await page.getByRole('radio', { name: 'By recipe' }).click();
    const groups = await page.locator('.shop-group').evaluateAll((all) => all.map((g) => [g.querySelector('.shop-group-title > span:not(.shop-count):not(.shop-plan-day-tag)')?.textContent || g.querySelector('.shop-group-title').textContent, (g.querySelector('.shop-plan-day-tag') || {}).textContent || null]));
    assert.deepEqual(groups, [
      ['Winter Stew', 'Mon 14 Dec, '], ['Garlic Pasta', 'Sat 19 Dec, '], ['Shepherd’s Pie', 'Sat 19 Dec, '], ['Tomato Soup', null], ['From several recipes', null],
    ]);
    // the heading reads as one: the day, then the recipe
    const name = await page.getByRole('heading', { name: /^Mon 14 Dec\s*,\s*Winter Stew · 1 line$/ }).count();
    assert.equal(name, 1);
  }));

// ---- the journey ----------------------------------------------------------------------------------------

test('journey: plan a recipe from its page, build the list, see the day on the list', () =>
  withPage(opts({ hash: '#/r/stew-1', stub: { mealPlanSeed: { entries: [] } } }), async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Winter Stew', level: 1 }).waitFor();
    await page.getByRole('button', { name: 'More' }).first().click();
    await page.getByRole('menuitem', { name: 'Add to meal plan' }).click();
    const add = page.getByRole('dialog', { name: 'Add to meal plan' });
    await add.getByRole('radio', { name: /^Fri 18/ }).check();
    await add.getByRole('button', { name: 'Add to Friday 18' }).click();
    await toast(page, 'Winter Stew added to Friday 18.').getByRole('button', { name: 'Open the plan' }).click();
    await ready(page);
    await page.locator('.plan-card', { hasText: 'Winter Stew' }).waitFor();
    await page.getByRole('button', { name: 'Build shopping list' }).click();
    await idle(page);
    assert.deepEqual((await rows(page)).map((r) => [r[1], r[2]]), [['add', 'new']]);
    await dlg(page).getByRole('button', { name: 'Update the list' }).click();
    await toast(page, 'Groceries is updated: 1 recipe added.').getByRole('button', { name: 'Show list' }).click();
    await page.getByRole('heading', { name: 'Groceries', level: 1 }).waitFor();
    const r = page.locator('.shop-recipe', { hasText: 'Winter Stew' });
    await r.waitFor();
    assert.equal(await r.locator('.shop-plan-day-tag').textContent(), 'Fri 18 Dec, ');
    assert.equal(listRecipes(stub)[0].plan_day, D(18));
  }));
