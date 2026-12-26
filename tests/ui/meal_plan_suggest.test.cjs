'use strict';
// Suggestions for the free days of the meal plan (docs/MEAL_PLAN.md 14.6, views/meal-plan-suggest.js):
// the dialog from the page's More menu (the text, the chips, Use up, the tick boxes) and the
// request it sends; the wait with Cancel; dashed cards with Keep and Other, Discard and Keep all
// (one batch, one message, one Undo, also for a shelf entry that is moved); the list behind
// Other with "Ask for more ideas" and "Choose from all recipes…"; a day filled by a second
// person; the picker's own list; a reload in the same tab; who is offered it; dishes that are not
// in the collection (the choice "Suggest": offered by rights, the dish card,
// Other, "Make a draft" through the editor to a planned meal, leaving the editor without saving,
// Keep all with a dish among the ideas, a day filled meanwhile). Against the stub of
// tests/ui/lib/stub-plan-suggest.cjs; the clock is fixed on Wednesday 16 December 2026.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { PLAN_ON } = require('./lib/stub-meal-plan.cjs');
after(closeBrowser);

const NOW = '2026-12-16T12:00:00';
const D = (n) => `2026-12-${String(n).padStart(2, '0')}`;
// Mon 14 to Sun 20 on screen; 14 and 15 are past; 16, 18 and 19 hold something: 17 and 20 are free
const SEED = { entries: [
  { id: 'm1', day: D(14), recipe: 'winter-stew', servings: 6 },
  { id: 'm2', day: D(16), recipe: 'shakshuka' },
  { id: 'n1', day: D(18), note: 'Eating out' },
  { id: 'm4', day: D(19), recipe: 'pancakes', servings: 4 },
  { id: 's1', day: null, recipe: 'lemon-rice', servings: 4 },
] };
const idea = (recipe, title, more = {}) => ({ recipe, title, image: null, reason: 'Quick and light.', servings: null, base_servings: 4, shares: [], uses_up: [], ...more });
/** The answer of the stub's model: three ideas for Thursday, the shelf's Lemon Rice first on Sunday. */
const ANSWER = (body) => ({
  days: body.days.map((d) => (d === D(17)
    ? { day: d, ideas: [
      idea('soup-1', 'Tomato Soup', { shares: [{ ingredient: 'tomato', entry: 'm2', title: 'Shakshuka' }], uses_up: ['tomato'] }),
      idea('salad-1', 'Green Salad', { base_servings: 2 }),
      idea('garlic-pasta', 'Garlic Pasta', { servings: 8 })] }
    : { day: d, ideas: [idea('rice-1', 'Lemon Rice', { shelf_entry: 's1', reason: 'Is on your shelf' }), idea('bread', 'Bread', { base_servings: 2 })] })),
  shelf: body.shelf ? [idea('salad-1', 'Green Salad')] : [],
});
const STUB = { pictures: true, mealPlan: PLAN_ON, mealPlanSeed: SEED, planSuggest: ANSWER, planSuggestMs: 200 };
const opts = (more = {}) => ({ hash: '#/plan/2026-12-14', login: 'alice', fixedTime: NOW, viewport: { width: 1280, height: 900 }, ...more,
  stub: { ...STUB, ...(more.stub || {}) }, allowHttp: [404, ...(more.allowHttp || [])] });

const day = (page, d) => page.locator(`.plan-day[data-day="${d}"]`);
const suggestion = (page, d) => page.locator(`.plan-card.is-suggestion[data-suggest-day="${d}"]`);
const toast = (page, text) => page.locator('#toasts .toast', { hasText: text });
const batches = (stub) => stub.log.filter((r) => r.method === 'POST' && r.path === '/api/meal-plan/batch');
const suggests = (stub) => stub.log.filter((r) => r.method === 'POST' && r.path === '/api/meal-plan/suggest');
const entryDay = (stub, id) => stub.planState().entries.get(id).day;

async function ready(page) {
  await page.locator('.plan-week').waitFor();
  await page.getByRole('heading', { name: 'Meal plan', level: 1 }).waitFor();
}
async function openDialog(page) {
  await page.locator('.plan-more').click();
  await page.getByRole('menuitem', { name: 'Suggest meals for free days…' }).click();
  const dlg = page.getByRole('dialog', { name: 'Suggest meals' });
  await dlg.waitFor();
  return dlg;
}
/** Ask with the dialog's defaults and wait for the cards. */
async function suggestAll(page) {
  const dlg = await openDialog(page);
  await dlg.getByRole('button', { name: 'Suggest' }).click();
  await dlg.waitFor({ state: 'detached' });
  await suggestion(page, D(17)).waitFor();
}

test('the dialog from the More menu: the free days, the chips add words, Use up and the tick boxes go into one request; the wait shows, then dashed cards', () =>
  withPage(opts(), async ({ page, stub }) => {
    await ready(page);
    stub.holdSuggest(true);
    const dlg = await openDialog(page);
    await dlg.getByText('An AI model picks meals from your recipes for the 2 free days from Thursday 17 to Sunday 20. Nothing is planned until you keep a suggestion.').waitFor();
    const text = dlg.getByRole('textbox', { name: /What are you after/ });
    assert.equal(await text.evaluate((x) => x === document.activeElement), true, 'the text has the focus');
    await dlg.getByRole('button', { name: 'One vegetarian' }).click();
    await dlg.getByRole('button', { name: 'Quick on weekdays' }).click();
    assert.equal(await text.inputValue(), 'One vegetarian meal. Quick meals on weekdays.');
    await dlg.getByRole('textbox', { name: /Use up/ }).fill('half a red cabbage');
    const recent = dlg.getByRole('checkbox', { name: 'Leave out what was planned in the last 4 weeks' });
    assert.equal(await recent.isChecked(), true);
    assert.equal(await dlg.getByRole('checkbox', { name: "Prefer recipes that share ingredients with this week's meals" }).isChecked(), true);
    await recent.uncheck();
    assert.equal(await dlg.getByRole('combobox', { name: 'Suggest' }).inputValue(), 'none', 'new dishes are offered, not chosen');
    await dlg.getByRole('button', { name: 'Suggest' }).click();
    await waitForRequests(stub, 'POST', '/api/meal-plan/suggest');
    assert.deepEqual(suggests(stub)[0].body, {
      from: D(14), to: D(20), days: [D(17), D(20)], shelf: false,
      note: 'One vegetarian meal. Quick meals on weekdays.', use_up: 'half a red cabbage', shared: true, skip_recent: false,
    });
    await dlg.waitFor({ state: 'detached' });
    // the wait, as the other AI features show it; the page stays usable
    const wait = page.locator('.plan-suggest-wait');
    await wait.getByText('Finding meals in your recipes.', { exact: false }).waitFor();
    await wait.getByRole('button', { name: 'Cancel the suggestions' }).waitFor();
    await page.getByRole('button', { name: 'Add to Thursday 17' }).waitFor();
    stub.holdSuggest(false);
    await suggestion(page, D(17)).waitFor();
    await wait.waitFor({ state: 'detached' });
    const card = suggestion(page, D(17));
    await card.getByText('Tomato Soup').waitFor();
    await card.getByText('Suggestion', { exact: true }).waitFor();
    assert.match(await card.locator('.plan-suggest-why').textContent(), /Quick and light\. Uses tomato\. Shares tomato with Shakshuka\./);
    assert.equal(await card.evaluate((x) => getComputedStyle(x).borderTopStyle), 'dashed');
    await suggestion(page, D(20)).getByText('Lemon Rice').waitFor();
    assert.match(await suggestion(page, D(20)).locator('.plan-suggest-why').textContent(), /Is on your shelf/);
    // no card on a past day, on a day that holds something, nothing written
    assert.equal(await page.locator('.plan-card.is-suggestion').count(), 2);
    assert.equal(stub.log.filter((r) => r.method !== 'GET' && /^\/api\/meal-plan\/(entries|batch)/.test(r.path)).length, 0);
    await page.locator('.plan-suggest-foot').getByText('2 suggestions. They are not part of the plan until you keep them.').waitFor();
    // the job is forgotten once its answer is on the page
    await waitForRequests(stub, 'DELETE', /^\/api\/meal-plan\/suggest\/sg1$/);
  }));

test('Keep: one batch for one card, a message with Undo, which takes it away again and brings the suggestion back', () =>
  withPage(opts(), async ({ page, stub }) => {
    await ready(page);
    await suggestAll(page);
    await page.getByRole('button', { name: 'Keep Tomato Soup for Thursday 17' }).click();
    await waitForRequests(stub, 'POST', '/api/meal-plan/batch');
    assert.deepEqual(batches(stub)[0].body, { add: [{ day: D(17), recipe: 'soup-1' }], update: [] });
    assert.ok(batches(stub)[0].headers['idempotency-key']);
    await day(page, D(17)).locator('.plan-card:not(.is-suggestion)', { hasText: 'Tomato Soup' }).waitFor();
    await suggestion(page, D(17)).waitFor({ state: 'detached' });
    await toast(page, 'Tomato Soup planned for Thursday 17.').getByRole('button', { name: 'Undo' }).click();
    await waitForRequests(stub, 'POST', '/api/meal-plan/batch', 2);
    assert.equal(batches(stub)[1].body.remove.length, 1);
    await suggestion(page, D(17)).waitFor();
    assert.equal(await day(page, D(17)).locator('.plan-card:not(.is-suggestion)').count(), 0);
  }));

test('Keep all: one batch with the add and the move of the shelf entry, one message, one Undo; a refused batch writes nothing and keeps the cards', () =>
  withPage(opts(), async ({ page, stub }) => {
    await ready(page);
    await suggestAll(page);
    await page.getByRole('button', { name: 'Keep all' }).click();
    await waitForRequests(stub, 'POST', '/api/meal-plan/batch');
    assert.deepEqual(batches(stub)[0].body, { add: [{ day: D(17), recipe: 'soup-1' }], update: [{ id: 's1', day: D(20) }] });
    await toast(page, '2 meals planned.').waitFor();
    assert.equal(await page.locator('#toasts .toast').count(), 1, 'one message');
    await day(page, D(20)).locator('.plan-card[data-entry-id="s1"]').waitFor();
    assert.equal(entryDay(stub, 's1'), D(20));
    assert.equal(await page.locator('.plan-card.is-suggestion').count(), 0);
    assert.equal(await page.locator('.plan-suggest-foot').count(), 0);
    await toast(page, '2 meals planned.').getByRole('button', { name: 'Undo' }).click();
    await waitForRequests(stub, 'POST', '/api/meal-plan/batch', 2);
    const undo = batches(stub)[1].body;
    assert.equal(undo.remove.length, 1);
    assert.deepEqual(undo.update, [{ id: 's1', day: null }]);
    await page.locator('.plan-shelf .plan-card[data-entry-id="s1"]').waitFor();
    assert.equal(entryDay(stub, 's1'), null);
    await suggestion(page, D(17)).waitFor();
    await suggestion(page, D(20)).waitFor();
    // a recipe deleted meanwhile: nothing is written, the cards stay
    stub.hidden.set('soup-1', 1e9);
    await page.getByRole('button', { name: 'Keep all' }).click();
    await waitForRequests(stub, 'POST', '/api/meal-plan/batch', 3);
    await page.locator('.plan-msg .banner-error').waitFor();
    assert.equal(entryDay(stub, 's1'), null, 'the move was not kept');
    assert.equal([...stub.planState().entries.values()].filter((e) => !e.removed_at && e.day === D(17)).length, 0);
    await suggestion(page, D(17)).waitFor();
    await suggestion(page, D(20)).waitFor();
  }));

test('Other: the day\'s ideas and the other days\' cards; a choice takes the card, one from another day moves; more ideas leave out what was offered; all recipes open the picker', () =>
  withPage(opts(), async ({ page, stub }) => {
    await ready(page);
    await suggestAll(page);
    await page.getByRole('button', { name: 'Other ideas for Thursday 17' }).click();
    let dlg = page.getByRole('dialog', { name: 'Other ideas for Thursday 17' });
    await dlg.getByRole('heading', { name: 'Ideas for Thursday 17', exact: true }).waitFor();
    assert.deepEqual(await dlg.locator('.plan-pick-title').allTextContents(), ['Tomato Soup', 'Green Salad', 'Garlic Pasta', 'Lemon Rice']);
    await dlg.getByText('Suggested for Sunday 20', { exact: false }).waitFor();
    await dlg.locator('.plan-pick-item', { hasText: 'Garlic Pasta' }).click();
    await dlg.waitFor({ state: 'detached' });
    await suggestion(page, D(17)).getByText('Garlic Pasta').waitFor();
    await suggestion(page, D(17)).getByText('8 servings').waitFor();
    // the card's Keep has the focus
    assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Keep Garlic Pasta for Thursday 17');
    // a recipe of another day moves: Sunday shows its next idea
    await page.getByRole('button', { name: 'Other ideas for Thursday 17' }).click();
    dlg = page.getByRole('dialog', { name: 'Other ideas for Thursday 17' });
    await dlg.locator('.plan-pick-item', { hasText: 'Lemon Rice' }).click();
    await suggestion(page, D(17)).getByText('Lemon Rice').waitFor();
    await suggestion(page, D(20)).getByText('Bread').waitFor();
    // Ask for more ideas: a new job for that day without what was offered
    await page.getByRole('button', { name: 'Other ideas for Thursday 17' }).click();
    await page.getByRole('dialog', { name: 'Other ideas for Thursday 17' }).getByRole('button', { name: 'Ask for more ideas' }).click();
    const ask = page.getByRole('dialog', { name: 'Suggest meals' });
    await ask.getByText('More ideas for Thursday 17, without the ones offered so far.', { exact: false }).waitFor();
    await ask.getByRole('button', { name: 'Suggest' }).click();
    await waitForRequests(stub, 'POST', '/api/meal-plan/suggest', 2);
    const body = suggests(stub)[1].body;
    assert.deepEqual(body.days, [D(17)]);
    assert.deepEqual([...body.exclude].sort(), ['bread', 'garlic-pasta', 'rice-1', 'salad-1', 'soup-1']);
    // every idea was offered already: the card stays as it was, the page says so
    await page.locator('.plan-suggest-bar').getByText('Nothing could be suggested', { exact: false }).waitFor();
    await suggestion(page, D(17)).getByText('Lemon Rice').waitFor();
    // Choose from all recipes…: the picker of the day
    await page.getByRole('button', { name: 'Other ideas for Thursday 17' }).click();
    await page.getByRole('dialog', { name: 'Other ideas for Thursday 17' }).getByRole('button', { name: 'Choose from all recipes…' }).click();
    await page.getByRole('dialog', { name: 'Add to Thursday 17' }).getByRole('searchbox', { name: 'Search recipes' }).waitFor();
  }));

test('a day filled by a second person loses its suggestion; Discard drops the rest; a reload in the tab shows them again', () =>
  withPage(opts(), async ({ page, stub }) => {
    await ready(page);
    await suggestAll(page);
    await page.reload();
    await ready(page);
    await suggestion(page, D(17)).waitFor();
    await suggestion(page, D(20)).waitFor();
    assert.equal(suggests(stub).length, 1, 'no new request after the reload');
    stub.planEdit((s, { add }) => add({ id: 'x1', day: D(20), note: 'At Anna\'s' }));
    await day(page, D(20)).locator('.plan-card', { hasText: 'At Anna' }).waitFor({ timeout: 12000 });
    await suggestion(page, D(20)).waitFor({ state: 'detached' });
    await page.locator('.plan-suggest-foot').getByText('1 suggestion.', { exact: false }).waitFor();
    await page.getByRole('button', { name: 'Discard' }).click();
    assert.equal(await page.locator('.plan-card.is-suggestion').count(), 0);
    assert.equal(await page.locator('.plan-suggest-foot').count(), 0);
    await page.reload();
    await ready(page);
    await page.waitForTimeout(300);
    assert.equal(await page.locator('.plan-card.is-suggestion').count(), 0);
  }));

test('the picker\'s line: "Suggest something for Thursday 17" fills the picker\'s own list; a choice adds the meal; the shelf has its own line', () =>
  withPage(opts(), async ({ page, stub }) => {
    await ready(page);
    await page.getByRole('button', { name: 'Add to Thursday 17' }).click();
    const pick = page.getByRole('dialog', { name: 'Add to Thursday 17' });
    await pick.getByRole('button', { name: 'Suggest something for Thursday 17' }).click();
    const ask = page.getByRole('dialog', { name: 'Suggest meals' });
    await ask.getByText('for Thursday 17', { exact: false }).first().waitFor();
    await ask.getByRole('button', { name: 'Suggest' }).click();
    await ask.waitFor({ state: 'detached' });
    await waitForRequests(stub, 'POST', '/api/meal-plan/suggest');
    assert.deepEqual(suggests(stub)[0].body.days, [D(17)]);
    assert.equal(suggests(stub)[0].body.shelf, false);
    await pick.getByRole('heading', { name: 'Suggested for Thursday' }).waitFor();
    assert.deepEqual(await pick.locator('.plan-pick-suggested .plan-pick-title').allTextContents(), ['Tomato Soup', 'Green Salad', 'Garlic Pasta']);
    assert.equal(await page.locator('.plan-card.is-suggestion').count(), 0, 'no card on the page');
    await pick.locator('.plan-pick-suggested .plan-pick-item', { hasText: 'Garlic Pasta' }).click();
    await waitForRequests(stub, 'POST', '/api/meal-plan/entries');
    assert.deepEqual(stub.log.filter((r) => r.method === 'POST' && r.path === '/api/meal-plan/entries')[0].body, { day: D(17), recipe: 'garlic-pasta', servings: 8 });
    await pick.waitFor({ state: 'detached' });
    await day(page, D(17)).locator('.plan-card', { hasText: 'Garlic Pasta' }).waitFor();
    // the shelf
    await page.getByRole('button', { name: 'Add to the shelf' }).locator('visible=true').click();
    const shelf = page.getByRole('dialog', { name: 'Add to the shelf' });
    await shelf.getByRole('button', { name: 'Suggest something for the shelf' }).click();
    await page.getByRole('dialog', { name: 'Suggest meals' }).getByRole('button', { name: 'Suggest' }).click();
    await waitForRequests(stub, 'POST', '/api/meal-plan/suggest', 2);
    assert.deepEqual(suggests(stub)[1].body.days, []);
    assert.equal(suggests(stub)[1].body.shelf, true);
    await shelf.getByRole('heading', { name: 'Suggested for the shelf' }).waitFor();
  }));

test('Cancel stops the job (DELETE); closing the picker stops its job; a broken answer says nothing could be suggested', () =>
  withPage(opts({ stub: { planSuggest: (body) => (body.note === 'broken' ? { days: [], shelf: [] } : ANSWER(body)) } }), async ({ page, stub }) => {
    await ready(page);
    stub.holdSuggest(true);
    const dlg = await openDialog(page);
    await dlg.getByRole('button', { name: 'Suggest' }).click();
    await page.getByRole('button', { name: 'Cancel the suggestions' }).click();
    await waitForRequests(stub, 'DELETE', /^\/api\/meal-plan\/suggest\/sg1$/);
    await page.locator('.plan-suggest-wait').waitFor({ state: 'detached' });
    // a second request while one runs is refused; the menu item points at the wait instead
    await page.getByRole('button', { name: 'Add to Thursday 17' }).click();
    const pick = page.getByRole('dialog', { name: 'Add to Thursday 17' });
    await pick.getByRole('button', { name: 'Suggest something for Thursday 17' }).click();
    await page.getByRole('dialog', { name: 'Suggest meals' }).getByRole('button', { name: 'Suggest' }).click();
    await pick.locator('.plan-suggest-wait').waitFor();
    await pick.getByRole('button', { name: 'Close' }).first().click();
    await waitForRequests(stub, 'DELETE', /^\/api\/meal-plan\/suggest\/sg2$/);
    stub.holdSuggest(false);
    const d2 = await openDialog(page);
    await d2.getByRole('textbox', { name: /What are you after/ }).fill('broken');
    await d2.getByRole('button', { name: 'Suggest' }).click();
    await page.locator('.plan-suggest-bar').getByText('Nothing could be suggested. Try other words, or fewer wishes.').waitFor();
    assert.equal(await page.locator('.plan-card.is-suggestion').count(), 0);
  }));

test('every day on screen planned: the dialog asks for the shelf, whose suggestion is a dashed card there', () =>
  withPage(opts({ stub: { mealPlanSeed: { entries: [...SEED.entries, { id: 'f1', day: D(17), note: 'Away' }, { id: 'f2', day: D(20), note: 'Away' }] } } }), async ({ page, stub }) => {
    await ready(page);
    const dlg = await openDialog(page);
    await dlg.getByText('for the shelf. Every day shown is planned already.', { exact: false }).waitFor();
    await dlg.getByRole('button', { name: 'Suggest' }).click();
    await waitForRequests(stub, 'POST', '/api/meal-plan/suggest');
    assert.deepEqual(suggests(stub)[0].body.days, []);
    assert.equal(suggests(stub)[0].body.shelf, true);
    const card = page.locator('.plan-shelf .plan-card.is-suggestion');
    await card.getByText('Green Salad').waitFor();
    await card.getByRole('button', { name: 'Keep Green Salad for the shelf' }).click();
    await waitForRequests(stub, 'POST', '/api/meal-plan/batch');
    assert.deepEqual(batches(stub)[0].body, { add: [{ day: null, recipe: 'salad-1' }], update: [] });
    await toast(page, 'Green Salad planned on the shelf.').waitFor();
  }));

test('offered only with the AI feature and the groups: switched off, without `ai`, without `meal_plan_write`', async () => {
  const offered = async (page) => {
    await ready(page);
    const more = page.locator('.plan-more');
    let item = 0;
    if (await more.count()) {
      await more.click();
      item = await page.getByRole('menuitem', { name: 'Suggest meals for free days…' }).count();
      await page.keyboard.press('Escape');
    }
    return item;
  };
  await withPage(opts({ stub: { ai: { plan_suggest: false } } }), async ({ page }) => {
    assert.equal(await offered(page), 0);
    await page.getByRole('button', { name: 'Add to Thursday 17' }).click();
    await page.getByRole('dialog', { name: 'Add to Thursday 17' }).getByRole('searchbox').waitFor();
    assert.equal(await page.getByRole('button', { name: /Suggest something/ }).count(), 0);
  });
  await withPage(opts({ stub: { access: { levels: { ai: 'admin' } } } }), async ({ page }) => {
    assert.equal(await offered(page), 0);
  });
  await withPage(opts({ stub: { access: { levels: { meal_plan_write: 'admin' } } } }), async ({ page }) => {
    assert.equal(await offered(page), 0);
  });
});

// ----- dishes that are not in the collection --------------------------------------------------------

const { dishIdea } = require('./lib/stub-plan-suggest.cjs');
/** With new_dishes: a new dish first on Thursday, then the collection's; Sunday as before. */
const DISH_ANSWER = (body) => {
  const a = ANSWER(body);
  if (body.new_dishes) {
    for (const d of a.days) if (d.day === D(17)) d.ideas.unshift(dishIdea('Mushroom Risotto', 'Rice cooked slowly with mushrooms and stock.', 'Something new for a cold day.', 6));
  }
  return a;
};
const dishOpts = (more = {}) => opts({ ...more, stub: { planSuggest: DISH_ANSWER, ...(more.stub || {}) } });
/** Ask for new dishes too and wait for the dish card. */
async function suggestDishes(page, note = '') {
  const dlg = await openDialog(page);
  if (note) await dlg.getByRole('textbox', { name: /What are you after/ }).fill(note);
  await dlg.getByRole('combobox', { name: 'Suggest' }).selectOption('also');
  await dlg.getByRole('button', { name: 'Suggest' }).click();
  await dlg.waitFor({ state: 'detached' });
  await page.locator('.plan-card.is-dish').first().waitFor();
}
const entryPosts = (stub) => stub.log.filter((r) => r.method === 'POST' && r.path === '/api/meal-plan/entries');
const dishDrafts = (stub) => stub.log.filter((r) => r.method === 'POST' && r.path === '/api/recipes/draft');

test('new dishes: the choice sends new_dishes; the dish card says it is new, has no picture or link and claims nothing shared; it is in the list behind Other', () =>
  withPage(dishOpts(), async ({ page, stub }) => {
    await ready(page);
    const dlg = await openDialog(page);
    const box = dlg.getByRole('combobox', { name: 'Suggest' });
    assert.equal(await box.inputValue(), 'none');
    assert.deepEqual(await box.locator('option').allTextContents(), ['Meals from my recipes', 'My recipes, and dishes I do not have yet', 'Only dishes I do not have yet']);
    assert.match(await box.evaluate((x) => x.getAttribute('aria-describedby').split(' ').map((id) => document.getElementById(id).textContent).join(' ')), /becomes a draft/);
    await page.keyboard.press('Escape');
    await suggestDishes(page);
    assert.equal(suggests(stub)[0].body.new_dishes, true);
    const card = suggestion(page, D(17));
    await card.getByText('New dish · makes a draft').waitFor();
    await card.getByText('Mushroom Risotto').waitFor();
    await card.getByText('6 servings').waitFor();
    assert.equal(await card.locator('img, .plan-card-pic, a').count(), 0, 'no picture and no link');
    const why = await card.locator('.plan-suggest-why').textContent();
    assert.match(why, /Something new for a cold day\. Rice cooked slowly with mushrooms and stock\./);
    assert.doesNotMatch(why, /Shares|Uses/);
    await card.getByRole('button', { name: 'Make a draft of the new dish Mushroom Risotto for Thursday 17' }).waitFor();
    assert.equal((await card.locator('.plan-suggest-draft').textContent()).trim(), 'Make a draft', 'the visible label says what it does');
    // Other: the dish is one of the day's ideas; another one takes the card, and the dish comes back
    await page.getByRole('button', { name: 'Other ideas for Thursday 17' }).click();
    let other = page.getByRole('dialog', { name: 'Other ideas for Thursday 17' });
    assert.deepEqual(await other.locator('.plan-pick-title').allTextContents(), ['Mushroom Risotto', 'Tomato Soup', 'Green Salad', 'Garlic Pasta', 'Lemon Rice']);
    assert.match(await other.locator('.plan-pick-item', { hasText: 'Mushroom Risotto' }).textContent(), /New dish · makes a draft/);
    await other.locator('.plan-pick-item', { hasText: 'Tomato Soup' }).click();
    await suggestion(page, D(17)).getByText('Tomato Soup').waitFor();
    await page.getByRole('button', { name: 'Other ideas for Thursday 17' }).click();
    other = page.getByRole('dialog', { name: 'Other ideas for Thursday 17' });
    assert.deepEqual(await other.locator('.plan-pick-title').allTextContents(), ['Tomato Soup', 'Mushroom Risotto', 'Green Salad', 'Garlic Pasta', 'Lemon Rice']);
    await other.locator('.plan-pick-item', { hasText: 'Mushroom Risotto' }).click();
    await suggestion(page, D(17)).getByText('New dish · makes a draft').waitFor();
    // the stub keeps the server's checks: without new_dishes no dish comes back
    assert.equal(stub.log.filter((r) => r.path === '/api/recipes/draft').length, 0, 'no draft yet');
  }));

test('only new dishes: the choice sends only_new_dishes and switches the two tick boxes off; every card is a new dish; more ideas leave out the dishes offered', () =>
  withPage(opts({ stub: { planSuggest: undefined } }), async ({ page, stub }) => {
    await ready(page);
    const dlg = await openDialog(page);
    const shared = dlg.getByRole('checkbox', { name: /share ingredients/ });
    const recent = dlg.getByRole('checkbox', { name: /last 4 weeks/ });
    assert.deepEqual([await shared.isDisabled(), await recent.isDisabled()], [false, false]);
    await dlg.getByRole('combobox', { name: 'Suggest' }).selectOption('only');
    assert.deepEqual([await shared.isDisabled(), await recent.isDisabled()], [true, true]);
    await dlg.getByRole('button', { name: 'Suggest' }).click();
    await dlg.waitFor({ state: 'detached' });
    await page.locator('.plan-card.is-dish').first().waitFor();
    const body = suggests(stub)[0].body;
    assert.equal(body.only_new_dishes, true);
    assert.equal(body.new_dishes, undefined);
    assert.equal(await page.locator('.plan-card.is-suggestion:not(.is-dish)').count(), 0, 'no recipe of the collection is offered');
    assert.ok(await page.locator('.plan-card.is-suggestion.is-dish').count() >= 2);
    await suggestion(page, D(17)).getByText(`New dish 1 for ${D(17)}`).waitFor();
    // more ideas for a day: the dishes offered so far go along, and the choice is remembered
    await page.getByRole('button', { name: 'Other ideas for Thursday 17' }).click();
    await page.getByRole('dialog', { name: 'Other ideas for Thursday 17' }).getByRole('button', { name: 'Ask for more ideas' }).click();
    const again = page.getByRole('dialog', { name: 'Suggest meals' });
    assert.equal(await again.getByRole('combobox', { name: 'Suggest' }).inputValue(), 'only');
    await again.getByRole('button', { name: 'Suggest' }).click();
    await again.waitFor({ state: 'detached' });
    const more = suggests(stub)[1].body;
    assert.equal(more.only_new_dishes, true);
    assert.ok(Array.isArray(more.exclude_dishes) && more.exclude_dishes.some((t) => t.startsWith('new dish 1 for')), JSON.stringify(more.exclude_dishes));
  }));

test('Make a draft: the AI writes the recipe, the editor opens with it and the plan target; saving plans the meal with its servings and says so with a way to the plan', () =>
  withPage(dishOpts(), async ({ page, stub }) => {
    await ready(page);
    await suggestDishes(page, 'Six of us on Thursday.');
    const release = stub.holdDrafts();
    await page.getByRole('button', { name: 'Make a draft of the new dish Mushroom Risotto for Thursday 17' }).click();
    const dlg = page.getByRole('dialog', { name: 'Make a draft' });
    await dlg.getByText('When you save it as a recipe, the meal is planned for Thursday 17 for 6 servings.', { exact: false }).waitFor();
    await dlg.getByRole('button', { name: 'Cancel the draft' }).waitFor();
    await waitForRequests(stub, 'POST', '/api/recipes/draft');
    assert.deepEqual(dishDrafts(stub)[0].body, { source: 'dish', dish: { title: 'Mushroom Risotto', description: 'Rice cooked slowly with mushrooms and stock.', servings: 6, wishes: 'Six of us on Thursday.' } });
    release();
    await page.getByRole('heading', { name: 'New recipe' }).waitFor();
    assert.equal(await page.inputValue('input[name=title]'), 'Mushroom Risotto');
    assert.equal(await page.inputValue('input[name=servings]'), '6');
    assert.match(await page.locator('.draft-notice').textContent(), /An AI model \(stub-model\) wrote this recipe for a new dish, “Mushroom Risotto”\./);
    const line = page.locator('.editor-plan-target');
    await line.getByText('When you save this recipe, it is planned for Thursday 17 for 6 servings in the meal plan.').waitFor();
    assert.equal(entryPosts(stub).length, 0, 'nothing planned before the save');
    // a trip to the Add screens and back keeps the form, and the target with it
    await page.evaluate(() => { location.hash = '#/new'; });
    await page.getByRole('heading', { name: 'Add a recipe' }).waitFor();
    await page.evaluate(() => { location.hash = '#/new/type'; });
    await page.getByRole('heading', { name: 'New recipe' }).waitFor();
    assert.equal(await page.inputValue('input[name=title]'), 'Mushroom Risotto');
    await line.getByText('planned for Thursday 17 for 6 servings', { exact: false }).waitFor();
    await page.locator('form button[type=submit]').click();
    await page.getByRole('heading', { name: 'Mushroom Risotto', level: 1 }).waitFor();
    const created = stub.log.find((r) => r.method === 'POST' && r.path === '/api/recipes');
    assert.ok(created);
    await waitForRequests(stub, 'POST', '/api/meal-plan/entries');
    const plan = entryPosts(stub)[0].body;
    assert.equal(plan.day, D(17));
    assert.equal(plan.servings, 6);
    assert.ok(stub.recipes.get(plan.recipe), 'the saved recipe is planned');
    assert.ok(entryPosts(stub)[0].headers['idempotency-key']);
    await toast(page, 'Recipe saved and planned for Thursday 17.').getByRole('button', { name: 'Open the plan' }).click();
    await ready(page);
    assert.equal(await page.evaluate(() => location.hash), '#/plan/2026-12-17');
    await day(page, D(17)).locator('.plan-card:not(.is-suggestion)', { hasText: 'Mushroom Risotto' }).waitFor();
  }));

test('leaving the editor without saving plans nothing, and the target does not stay with a later draft; "Do not plan it" drops it', () =>
  withPage(dishOpts(), async ({ page, stub }) => {
    await ready(page);
    await suggestDishes(page);
    await page.getByRole('button', { name: 'Make a draft of the new dish Mushroom Risotto for Thursday 17' }).click();
    await page.getByRole('heading', { name: 'New recipe' }).waitFor();
    await page.locator('.editor-plan-target').getByText('planned for Thursday 17', { exact: false }).waitFor();
    // left for the plan without saving: the editor asks, and nothing is planned
    await page.evaluate(() => { location.hash = '#/plan/2026-12-14'; });
    await page.getByRole('dialog', { name: 'Leave without saving?' }).getByRole('button', { name: 'Leave' }).click();
    await ready(page);
    assert.equal(entryPosts(stub).length, 0);
    // a new recipe opened afterwards has no target
    await page.evaluate(() => { location.hash = '#/new/type'; });
    await page.getByRole('heading', { name: 'New recipe' }).waitFor();
    assert.equal(await page.locator('.editor-plan-target').isHidden(), true);
    await page.fill('input[name=title]', 'Plain Toast');
    await page.fill('textarea[name=body]', 'Toast @bread{2%slices}.');
    await page.locator('form button[type=submit]').click();
    await page.getByRole('heading', { name: 'Plain Toast', level: 1 }).waitFor();
    await page.waitForTimeout(300);
    assert.equal(entryPosts(stub).length, 0, 'the plain recipe is not planned');
    // a second dish draft, whose target is dropped before the save
    await page.evaluate(() => { location.hash = '#/plan/2026-12-14'; });
    await ready(page);
    await suggestDishes(page);
    await page.getByRole('button', { name: 'Make a draft of the new dish Mushroom Risotto for Thursday 17' }).click();
    await page.getByRole('heading', { name: 'New recipe' }).waitFor();
    await page.locator('.editor-plan-target').getByRole('button', { name: 'Do not plan it' }).click();
    assert.equal(await page.locator('.editor-plan-target').isHidden(), true);
    await page.locator('form button[type=submit]').click();
    await page.getByRole('heading', { name: 'Mushroom Risotto', level: 1 }).waitFor();
    await page.waitForTimeout(300);
    assert.equal(entryPosts(stub).length, 0, 'dropped: not planned');
  }));

test('Keep all with a dish among the ideas plans the collection\'s in one batch and leaves the dish card; a day filled meanwhile drops it', () =>
  withPage(dishOpts(), async ({ page, stub }) => {
    await ready(page);
    await suggestDishes(page);
    await page.getByRole('button', { name: 'Keep all' }).click();
    await waitForRequests(stub, 'POST', '/api/meal-plan/batch');
    assert.deepEqual(batches(stub)[0].body, { add: [], update: [{ id: 's1', day: D(20) }] });
    await toast(page, 'Lemon Rice planned for Sunday 20. The new dish stays on the page: make its draft one at a time with “Make a draft”.').waitFor();
    assert.equal(dishDrafts(stub).length, 0, 'no draft is started by Keep all');
    await suggestion(page, D(17)).getByText('Mushroom Risotto').waitFor();
    await page.locator('.plan-suggest-foot').getByText('1 suggestion.', { exact: false }).waitFor();
    // only the dish left: Keep all plans nothing and says why
    await page.getByRole('button', { name: 'Keep all' }).click();
    await toast(page, 'Nothing was planned. The new dish stays on the page').waitFor();
    assert.equal(batches(stub).length, 1);
    // another person fills Thursday: the dish card goes like any suggestion
    stub.planEdit((s, { add }) => add({ id: 'x1', day: D(17), note: 'Out' }));
    await day(page, D(17)).locator('.plan-card', { hasText: 'Out' }).waitFor({ timeout: 12000 });
    await suggestion(page, D(17)).waitFor({ state: 'detached' });
  }));

test('new dishes are offered only to those who may make drafts: not with drafts off, without `modify`, without `add`', async () => {
  const box = async (page) => {
    await ready(page);
    const dlg = await openDialog(page);
    return dlg.getByRole('combobox', { name: 'Suggest' }).count();
  };
  await withPage(dishOpts(), async ({ page }) => { assert.equal(await box(page), 1); });
  await withPage(dishOpts({ stub: { ai: { drafts: false } } }), async ({ page }) => { assert.equal(await box(page), 0); });
  await withPage(dishOpts({ stub: { access: { levels: { modify: 'admin' } } } }), async ({ page }) => { assert.equal(await box(page), 0); });
  await withPage(dishOpts({ stub: { access: { levels: { add: 'admin' } } } }), async ({ page }) => { assert.equal(await box(page), 0); });
});
