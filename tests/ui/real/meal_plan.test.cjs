'use strict';
// The meal plan against the REAL server (examples/ui_server.rs started with `--shopping
// --meal-plan`): the week page (views/meal-plan.js) and the list built from the plan
// (views/shopping-add.js), with the real router, the real service and the dev Postgres. What
// the pages send and what the server answers are both real. The test repository has Garlic
// Pasta (servings 4) and Bread (servings 2). The days are the browser's own: the plan is made
// on today, so the week on screen holds it whatever the date.
const { test, after } = require('node:test');
const { withRealPage, closeBrowser, available, assert } = require('../lib/real-server.cjs');
after(closeBrowser);

const skip = available() ? false : 'dev/cargo.sh not found (set RECIPE_CARGO)';
const PLAN = { serverArgs: ['--shopping', '--meal-plan'], timeout: 20000 };

const csrfOf = async (page) => (await (await page.request.get('/api/me')).json()).csrf;
/** A call of the API with the page's session. */
async function call(page, method, path, data) {
  const r = await page.request.fetch(path, { method, headers: { 'x-csrf-token': await csrfOf(page), 'content-type': 'application/json' }, data: data === undefined ? undefined : data });
  return { status: r.status(), body: await r.json().catch(() => null) };
}
const today = (page) => page.evaluate(() => { const d = new Date(); const p = (n) => String(n).padStart(2, '0'); return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}`; });
const planOf = async (page, d) => (await call(page, 'GET', `/api/meal-plan?from=${d}&to=${d}`)).body.entries;
const listOf = async (page) => (await call(page, 'GET', '/api/shopping/lists/default')).body;
const card = (page, id) => page.locator(`.plan-card[data-entry-id="${id}"]`);
const toast = (page, text) => page.locator('#toasts .toast', { hasText: text });
const build = (page) => page.getByRole('dialog', { name: /shopping list/i });
async function add(page, body) {
  const r = await call(page, 'POST', '/api/meal-plan/entries', body);
  assert.equal(r.status, 201, JSON.stringify(r.body));
  return r.body.entry;
}
async function openPlan(page) {
  await page.evaluate(() => { location.hash = '#/plan'; });
  await page.locator('.plan-week').waitFor();
}
/** Poll until `fn` answers true. */
async function until(fn, what) {
  for (let i = 0; i < 100; i += 1) { if (await fn()) return; await new Promise((r) => setTimeout(r, 100)); }
  assert.fail('timed out: ' + what);
}
/** Open the build dialog and wait for its preview. */
async function openBuild(page) {
  await page.getByRole('button', { name: 'Build shopping list' }).click();
  await build(page).locator('.shop-plan-entries').waitFor();
  await page.waitForFunction(() => !document.querySelector('.shop-add-lines.is-updating'));
}
/** The rows of the dialog that are recipes (leftovers and notes are listed too and buy nothing). */
const rows = (page) => build(page).locator('.shop-plan-row').evaluateAll((all) => all.map((x) => [x.dataset.entryId, x.dataset.action]).filter((r) => !['leftover', 'note'].includes(r[1])));

test('the week on the real server: the cards of a day, add from the picker, move in the day, remove, and Undo of both', { skip }, () =>
  withRealPage(PLAN, async ({ page }) => {
    const d = await today(page);
    const pasta = await add(page, { day: d, recipe: 'garlic-pasta', servings: 6 });
    const left = await add(page, { day: d, leftover_of: pasta.id });
    const note = await add(page, { day: d, note: 'Eating out' });
    await openPlan(page);
    const ids = () => page.locator(`.plan-day[data-day="${d}"] .plan-card`).evaluateAll((all) => all.map((x) => x.dataset.entryId));
    await card(page, note.id).waitFor();
    assert.deepEqual(await ids(), [pasta.id, left.id, note.id]);
    assert.match(await card(page, pasta.id).textContent(), /Garlic Pasta/);
    assert.match(await card(page, left.id).textContent(), /Garlic Pasta/);

    // add Bread from the day's picker
    await page.locator(`.plan-day[data-day="${d}"] .plan-add, .plan-day[data-day="${d}"] .plan-add-head`).locator('visible=true').first().click();
    const pick = page.getByRole('dialog', { name: /^Add to / });
    await pick.locator('.plan-pick-item', { hasText: 'Bread' }).first().click();
    await pick.waitFor({ state: 'detached' });
    await page.locator(`.plan-day[data-day="${d}"] .plan-card`, { hasText: 'Bread' }).waitFor();
    const bread = (await planOf(page, d)).find((e) => e.title === 'Bread');
    assert.equal(bread.kind, 'recipe');
    assert.equal(bread.servings, 2);

    // move Bread to the start of the day with the dialog, then Undo
    await card(page, bread.id).locator('.plan-card-more').click();
    await page.getByRole('menuitem', { name: 'Move…' }).click();
    const move = page.getByRole('dialog', { name: 'Move Bread' });
    await move.getByRole('combobox', { name: 'Place in the day' }).selectOption({ label: 'At the start' });
    await move.getByRole('button', { name: 'Move', exact: true }).click();
    await move.waitFor({ state: 'detached' });
    await until(async () => (await planOf(page, d))[0].id === bread.id, 'Bread first on the server');
    await until(async () => (await ids())[0] === bread.id, 'Bread first on the page');
    await page.locator('#toasts .toast', { hasText: 'Bread moved' }).getByRole('button', { name: 'Undo' }).click();
    await until(async () => (await planOf(page, d)).at(-1).id === bread.id, 'Bread last again on the server');
    await until(async () => (await ids()).at(-1) === bread.id, 'Bread last again on the page');

    // remove the note, then Undo brings the same entry back
    await card(page, note.id).locator('.plan-card-more').click();
    await page.getByRole('menuitem', { name: 'Remove' }).click();
    await until(async () => !(await planOf(page, d)).some((e) => e.id === note.id), 'the note gone on the server');
    await page.locator('#toasts .toast').last().getByRole('button', { name: 'Undo' }).click();
    await until(async () => (await planOf(page, d)).some((e) => e.id === note.id), 'the note back on the server');
    await card(page, note.id).waitFor();
  }));

test('the list from the plan on the real server: a first build, the day on the list, an Update after the plan changed, and one that changes nothing', { skip }, () =>
  withRealPage(PLAN, async ({ page }) => {
    const d = await today(page);
    const pasta = await add(page, { day: d, recipe: 'garlic-pasta' });
    const bread = await add(page, { day: d, recipe: 'bread' });
    await add(page, { day: d, leftover_of: pasta.id });
    await openPlan(page);
    await card(page, bread.id).waitFor();

    // a first build: both recipes are new
    await openBuild(page);
    assert.deepEqual(await rows(page), [[pasta.id, 'add'], [bread.id, 'add']]);
    await build(page).getByRole('button', { name: 'Update the list' }).click();
    await toast(page, 'is updated').waitFor();
    let list = await listOf(page);
    assert.deepEqual(list.recipes.map((r) => [r.recipe_title, r.plan_entry_id, r.plan_day]), [['Garlic Pasta', pasta.id, d], ['Bread', bread.id, d]]);
    assert.ok(list.items.some((i) => /spaghetti/.test(i.display_text)), 'the pasta is on the list');

    // the list page shows the day
    await toast(page, 'is updated').getByRole('button', { name: 'Show list' }).click();
    const side = page.locator('.shop-recipe', { hasText: 'Garlic Pasta' });
    await side.waitFor();
    assert.match(await side.locator('.shop-plan-day-tag').textContent(), /^\w{3} \d{1,2} \w{3}/);

    // the plan changes: Bread goes, the pasta is for 8
    assert.equal((await call(page, 'DELETE', `/api/meal-plan/entries/${bread.id}`)).status, 200);
    assert.equal((await call(page, 'PATCH', `/api/meal-plan/entries/${pasta.id}`, { servings: 8 })).status, 200);
    await openPlan(page);
    await card(page, pasta.id).waitFor();
    await openBuild(page);
    assert.deepEqual((await rows(page)).sort(), [[bread.id, 'remove'], [pasta.id, 'rescale']].sort());
    await build(page).getByRole('button', { name: 'Update the list' }).click();
    await toast(page, 'is updated').waitFor();
    list = await listOf(page);
    assert.deepEqual(list.recipes.map((r) => [r.recipe_title, r.servings]), [['Garlic Pasta', 8]]);
    assert.ok(list.items.some((i) => /400 g spaghetti/.test(i.display_text)), JSON.stringify(list.items.map((i) => i.display_text)));

    // nothing changed since: the dialog says so and the list stays at its revision
    const revision = list.list.revision;
    await page.locator('#toasts .toast').first().waitFor({ state: 'detached', timeout: 15000 }).catch(() => {});
    await openBuild(page);
    assert.deepEqual(await rows(page), [[pasta.id, 'keep']]);
    assert.equal(await build(page).getByRole('button', { name: 'Update the list' }).isDisabled(), true);
    assert.equal((await listOf(page)).list.revision, revision);
  }));
