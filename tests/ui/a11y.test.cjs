'use strict';
// Accessibility (WCAG 2.2 AA) across the whole UI. There is no axe-core in this repository, so
// tests/ui/lib/a11y.cjs holds our own generic checks (names, labels, ids, ARIA, headings,
// landmarks, images, contrast of every rendered text in both themes, control boundaries, target
// sizes on phones, focus indicators). This file runs them over every route and the key states
// (open dialogs, sheets and menus, errors, logged in and out), then walks the keyboard journeys,
// checks the live regions and the semantics a screen reader relies on, reflow at 320px, text
// spacing, forced colours, reduced motion and timing.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { audit, focusAudit } = require('./lib/a11y.cjs');
const { PIC, detailFromSource } = require('./lib/stub-server.cjs');
const { ON: SHOP_ON, SAMPLE: SHOP_SAMPLE, ADD_SAMPLE: SHOP_ADD_SAMPLE } = require('./lib/stub-shopping.cjs');
after(closeBrowser);

const PASTA = '4380bdd6-9afa-53d0-b469-947a22366a98';
const STALE = '855de33a-5133-54b2-ba9b-cb10a878bf9b';
const PHONE = { width: 360, height: 740 };
const PRIMARY = '.btn, .pill, .menu-item, .chip-timer, .menu-button';
const PICS = { pictures: true };
const GEN = { pictures: true, imageGen: true };
const SHOP = { shopping: SHOP_ON, shoppingSeed: SHOP_SAMPLE };
// the meal plan (meal_plan.test.cjs): seven days with a card of every kind, on a fixed Wednesday;
// the plan opens on Tuesday 15 (yesterday holds leftovers not ticked), Shakshuka of today is cooked
// (a ticked card), and two recipes wait on the shelf
const { PLAN_ON } = require('./lib/stub-meal-plan.cjs');
const PLAN_NOW = '2026-12-16T12:00:00';
// the days are drawn (Thursday 17 is in the first seven days at every width)
const planReady = (p) => p.locator('[data-entry-id="m3"]').waitFor();
const PLAN_WEEK = [
  { id: 'm1', day: '2026-12-14', recipe: 'winter-stew', servings: 5 },
  { id: 'l1', day: '2026-12-15', leftover_of: 'm1' },
  { id: 'm2', day: '2026-12-16', recipe: 'shakshuka' },
  { id: 'm3', day: '2026-12-17', recipe: 'tomato-soup' },
  { id: 'n1', day: '2026-12-18', note: 'Eating out' },
  { id: 'm4', day: '2026-12-19', recipe: 'pancakes', servings: 6 },
  { id: 'm5', day: '2026-12-19', recipe: 'garlic-pasta', servings: 2 },
  { id: 'm6', day: '2026-12-20', recipe_id: 'gone-1', recipe_title: 'Shepherd’s Pie' },
];
const PLAN = { pictures: true, mealPlan: PLAN_ON, mealPlanSeed: { entries: [
  ...PLAN_WEEK.map((e) => (e.id === 'm2' ? { ...e, done: true } : e)),
  { id: 's1', day: null, recipe: 'lemon-rice', servings: 4 },
  { id: 's2', day: null, recipe: 'green-salad' },
] } };
// the build states: the clock on Sunday 13 and the plan opened on Monday 14, so the seven days on
// screen are Mon 14 to Sun 20 and the build takes all of them (MEAL_PLAN.md 14.5)
const PLAN_SHOP_NOW = '2026-12-13T12:00:00';
const PLAN_SHOP_HASH = '#/plan/2026-12-14';
const PLAN_BASE = { pictures: true, mealPlan: PLAN_ON, mealPlanSeed: { entries: PLAN_WEEK } };
const SHOP_ADD = { shopping: SHOP_ON, shoppingSeed: SHOP_ADD_SAMPLE };
// the shopping list from the plan (meal_plan_list.test.cjs): the week with shopping lists on; a list
// that holds recipes of the week, so an Update shows every kind of row (one taken off by hand, one
// bought and cleared, one whose servings changed, one no longer planned, one deleted)
const PLAN_SHOP = { ...PLAN_BASE, shopping: SHOP_ON, shoppingSeed: { lists: [{ id: 'groceries', name: 'Groceries', is_default: true }, { id: 'costco', name: 'Costco run' }] } };
const PLAN_SRC = (lr, title, amount) => ({ kind: 'recipe', list_recipe_id: lr, recipe_title: title, amount_text: amount });
const PLAN_UPDATE = { ...PLAN_BASE, shopping: SHOP_ON, shoppingSeed: { lists: [{ id: 'groceries', name: 'Groceries', is_default: true,
  declined: { m1: 'removed', m5: 'emptied' },
  recipes: [
    { id: 'lr-shak', recipe_id: 'shakshuka-1', recipe_title: 'Shakshuka', servings: 2, base_servings: 2, scale_factor: 1, plan_entry_id: 'm2', plan_day: '2026-12-16', item_ids: ['eggs'] },
    { id: 'lr-pan', recipe_id: 'pancakes-1', recipe_title: 'Pancakes', servings: 4, base_servings: 4, scale_factor: 1, plan_entry_id: 'm4', plan_day: '2026-12-19', item_ids: ['flour'] },
    { id: 'lr-old', recipe_id: 'soup-1', recipe_title: 'Tomato Soup', servings: 4, base_servings: 4, scale_factor: 1, plan_entry_id: 'old-1', plan_day: '2026-12-18', item_ids: ['cream'] },
  ],
  items: [
    { id: 'eggs', name: 'eggs', amount_text: '4', sources: [PLAN_SRC('lr-shak', 'Shakshuka', '4')] },
    { id: 'flour', name: 'flour', amount_text: '200 g', sources: [PLAN_SRC('lr-pan', 'Pancakes', '200 g')] },
    { id: 'cream', name: 'heavy cream', amount_text: '200 ml', sources: [PLAN_SRC('lr-old', 'Tomato Soup', '200 ml')] },
    { id: 'towels', name: 'paper towels', food_key: null, aisle: 'Household' },
  ] }] } };
const planBuildOpen = async (p) => {
  await planReady(p); await p.getByRole('button', { name: 'Build shopping list' }).click();
  await p.locator('.shop-plan-entries').waitFor(); await p.waitForFunction(() => !document.querySelector('.shop-add-lines.is-updating'));
};
const SHOP_FOODS = { shopping: SHOP_ON, shoppingSeed: { ...SHOP_SAMPLE, foods: [{ name: 'tahini', aisle: 'International', source: 'ai' }, { name: 'liquid smoke', aisle: 'Condiments & oils', source: 'user' }] } };
// Settings → Shopping lists → "Where lists go" (shopping_dest.test.cjs)
const DEST_LISTS = { lists: [{ ...SHOP_SAMPLE.lists[0] }, { id: 'costco', name: 'Costco run', items: [] }] };
const DEST_HA = { shopping: SHOP_ON, shoppingSeed: DEST_LISTS, shoppingDest: { settings: { type: 'home_assistant', url: 'http://homeassistant.local:8123' }, secret: true,
  mappings: [{ list_id: DEST_LISTS.lists[0].id, remote_list: 'todo.groceries', remote_name: 'Groceries', status: 'error', last_error: 'Home Assistant answered 401', retry_at: '2026-12-12T09:15:00Z', last_push_at: '2026-12-12T08:00:00Z' }] } };
const DEST_WEBHOOK = { shopping: SHOP_ON, shoppingSeed: DEST_LISTS, shoppingDest: { settings: { type: 'webhook', url: 'https://automation.example.org/hook' } } };
const SHOP_DEST = { shopping: SHOP_ON, shoppingSeed: { lists: [{ ...SHOP_SAMPLE.lists[0], destination: { type: 'home_assistant', remote_name: 'todo.groceries', status: 'error', last_sync_at: '2026-12-12T08:00:00Z', last_error: 'Home Assistant answered 401', retry_at: '2026-12-12T09:15:00Z' } }] } };
const PNG_1PX = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==', 'base64');

const active = (page) => page.evaluate(() => {
  const a = document.activeElement;
  return a ? (a.getAttribute('aria-label') || a.textContent || a.id || a.tagName).trim() : null;
});
const settle = (page) => page.waitForTimeout(150);
async function ready(page) {
  await page.locator('h1').first().waitFor();
  await page.locator('[aria-busy=true]').first().waitFor({ state: 'detached', timeout: 3000 }).catch(() => {});
  await settle(page);
}
/** What the app's announcer regions said last (polite and assertive). */
const announced = (page) => page.evaluate(() => [...document.querySelectorAll('[data-announcer]')].map((r) => r.textContent).join(' | '));

// ---- generic checks on every route and state ---------------------------------------------------

// the local accounts of the settings states, and a small import: a new recipe, a certain match,
// a probable match and a file that fails
const PEOPLE = [{ name: 'alice', password: 'correct horse', role: 'admin' }, { name: 'admin', password: 'correct horse', role: 'admin' }, { name: 'bo', password: 'correct horse', role: 'user', last_login_at: null }];
const IMPORT_FILES = [
  ['lentil-soup.cook', '---\ntitle: Lentil Soup\n---\n\nSimmer @lentils{200%g}.\n'],
  ['pasta-from-phone.cook', `---\ntitle: Garlic Pasta\nid: ${PASTA}\n---\n\nBoil @spaghetti{500%g}.\n\nOnly in the imported version.\n`],
  ['my-bread.cook', '>> title: Bread\n\nMix @flour{400%g}. Another bread.\n'],
  ['empty.cook', ''],
];
async function importFiles(p, list) {
  const [fc] = await Promise.all([p.waitForEvent('filechooser'), p.getByRole('button', { name: 'Choose files' }).click()]);
  await fc.setFiles(list.map(([name, text]) => ({ name, mimeType: 'text/plain', buffer: Buffer.from(text) })));
}

/** On the recipe page by weight: "Liquids" from the Weight options menu, and the answer in. */
async function weighLiquids(p) {
  await p.getByRole('button', { name: 'Weight options' }).click();
  await p.getByRole('menuitemcheckbox', { name: 'Liquids' }).click();
  await p.locator('.weights-toggle[aria-busy]').waitFor({ state: 'detached' });
}
const STATES = [
  { name: 'home', hash: '#/' },
  { name: 'home, logged in', hash: '#/', login: true },
  { name: 'home, no results', hash: '#/?q=zzzz' },
  { name: 'home, a filter on', hash: '#/?category=Dinner' },
  { name: 'home, select mode with two chosen', hash: '#/', login: true, act: async (p) => {
    await p.getByRole('button', { name: 'Select recipes', exact: true }).click();
    await p.getByRole('checkbox', { name: 'Bread' }).check(); await p.getByRole('checkbox', { name: 'Garlic Pasta' }).check();
    await p.getByText('2 recipes selected').waitFor();
  } },
  { name: 'home, Remove dialog', hash: '#/', login: true, act: async (p) => {
    await p.getByRole('button', { name: 'Select recipes', exact: true }).click();
    await p.getByRole('checkbox', { name: 'Bread' }).check();
    await p.getByRole('region', { name: 'Selected recipes' }).getByRole('button', { name: 'Remove' }).click();
    await p.getByRole('button', { name: 'Remove 1 recipe' }).waitFor();
  } },
  // the Today line of the meal plan (home_today.test.cjs): today's Shakshuka, cooked
  { name: 'home, the Today line', hash: '#/', login: true, stub: { ...PLAN, mealPlan: { ...PLAN_ON, home_today: true } }, fixedTime: PLAN_NOW, act: async (p) => { await p.locator('.home-today:not([hidden]) .home-today-meal').first().waitFor(); } },
  { name: 'recipe', hash: '#/r/' + PASTA },
  { name: 'recipe, logged in, More menu open', hash: '#/r/' + PASTA, login: true, act: async (p) => { await p.getByRole('button', { name: 'More actions' }).click(); await p.getByRole('menu').waitFor(); } },
  { name: 'recipe, Scale sheet with a result', hash: '#/r/' + PASTA, login: true, act: async (p) => {
    await p.getByRole('button', { name: 'Scale' }).click();
    const d = p.getByRole('dialog'); await d.getByLabel('Servings', { exact: true }).fill('8'); await d.locator('.scale-result').waitFor();
  } },
  { name: 'recipe, Scale sheet with an AI result', hash: '#/r/' + PASTA, login: true, act: async (p) => {
    await p.getByRole('button', { name: 'Scale' }).click();
    const d = p.getByRole('dialog'); await d.getByLabel('Servings', { exact: true }).fill('8'); await d.getByRole('button', { name: 'Refine with AI' }).click();
    await d.getByRole('heading', { name: 'Refined with AI' }).waitFor();
  } },
  { name: 'recipe, amounts by weight, with ticks', hash: '#/r/' + PASTA, login: true, act: async (p) => {
    await p.getByRole('button', { name: 'By weight', exact: true }).click();
    await weighLiquids(p);
    await p.locator('.weights-disclaimer').waitFor();
    await p.locator('.ingredient .ing-from').first().waitFor();
    // ticked: the count and its small Clear under the list are checked too (targets on a phone)
    await p.locator('.recipe-panel ul.ingredients input[type=checkbox]').first().check();
    await p.getByRole('button', { name: 'Clear ticks' }).waitFor();
  } },
  { name: 'recipe, by weight, Weight options menu open with its note', hash: '#/r/' + PASTA, act: async (p) => {
    await p.getByRole('button', { name: 'By weight', exact: true }).click();
    await weighLiquids(p);
    await p.getByRole('button', { name: 'Weight options' }).click();
    await p.getByRole('menuitemcheckbox', { name: 'Small spoon amounts' }).click();
    await p.locator('.weights-toggle[aria-busy]').waitFor({ state: 'detached' });
    await p.getByRole('button', { name: 'Weight options' }).click();
    await p.locator('.weights-small-hint').waitFor();
  } },
  { name: 'recipe, Keep these weights sheet', hash: '#/r/' + PASTA, login: true, act: async (p) => {
    await p.getByRole('button', { name: 'By weight', exact: true }).click();
    await weighLiquids(p);
    await p.getByRole('button', { name: 'Keep these weights' }).click();
    await p.getByRole('dialog').locator('.history-diff').waitFor();
  } },
  { name: 'recipe, Scale sheet by weight', hash: '#/r/' + PASTA, login: true, act: async (p) => {
    await p.getByRole('button', { name: 'By weight', exact: true }).click();
    await weighLiquids(p);
    await p.locator('.weights-disclaimer').waitFor();
    await p.getByRole('button', { name: 'Scale' }).click();
    const d = p.getByRole('dialog'); await d.getByLabel('Servings', { exact: true }).fill('8'); await d.locator('.scale-weight-disclaimer').waitFor();
    await d.locator('.scale-estimate').first().waitFor();
  } },
  { name: 'recipe, Scale sheet with a factor out of range', hash: '#/r/' + PASTA, act: async (p) => {
    await p.getByRole('button', { name: 'Scale' }).click();
    const d = p.getByRole('dialog'); await d.getByRole('radio', { name: 'Factor' }).click(); await d.getByLabel('Factor', { exact: true }).fill('50');
    await p.getByText('Enter a factor from 0.05 to 20.').waitFor();
  } },
  { name: 'recipe, Ask sheet logged in', hash: '#/r/' + PASTA, login: true, act: async (p) => { await p.getByRole('button', { name: 'Ask' }).click(); await p.getByRole('dialog').waitFor(); } },
  { name: 'recipe, Ask sheet from Substitute', hash: '#/r/' + PASTA, login: true, act: async (p) => { await p.getByRole('button', { name: 'Substitute garlic' }).click(); await p.getByRole('dialog').waitFor(); } },
  { name: 'recipe, Variation sheet', hash: '#/r/' + PASTA, login: true, act: async (p) => { await p.getByRole('button', { name: 'More actions' }).click(); await p.getByRole('menuitem', { name: 'Make a variation' }).click(); await p.getByRole('dialog').waitFor(); } },
  { name: 'recipe, Ask sheet for a visitor (the AI open to anyone)', hash: '#/r/' + PASTA, stub: { access: { levels: { ai: 'anyone' } } }, act: async (p) => { await p.getByRole('button', { name: 'Ask' }).click(); await p.getByRole('dialog').waitFor(); } },
  { name: 'temporary variation (Use once)', hash: '#/r/' + PASTA, login: true, act: async (p) => {
    await p.getByRole('button', { name: 'More actions' }).click(); await p.getByRole('menuitem', { name: 'Make a variation' }).click(); const d = p.getByRole('dialog'); await d.getByLabel('What should change?').fill('Less garlic.');
    await d.getByRole('button', { name: 'Use once' }).click(); await p.locator('.once-page .recipe-method li').first().waitFor();
  } },
  { name: 'temporary variation, Discard confirm', hash: '#/r/' + PASTA, login: true, act: async (p) => {
    await p.getByRole('button', { name: 'More actions' }).click(); await p.getByRole('menuitem', { name: 'Make a variation' }).click(); const d = p.getByRole('dialog'); await d.getByLabel('What should change?').fill('Less garlic.');
    await d.getByRole('button', { name: 'Use once' }).click(); await p.locator('.once-page .recipe-method li').first().waitFor();
    await p.getByRole('button', { name: 'Discard' }).click(); await p.getByRole('dialog', { name: 'Discard this variation?' }).waitFor();
  } },
  { name: 'recipe with a temporary variation listed', hash: '#/r/' + PASTA, login: true, act: async (p) => {
    await p.getByRole('button', { name: 'More actions' }).click(); await p.getByRole('menuitem', { name: 'Make a variation' }).click(); const d = p.getByRole('dialog'); await d.getByLabel('What should change?').fill('Less garlic.');
    await d.getByRole('button', { name: 'Use once' }).click(); await p.locator('.once-page .recipe-method li').first().waitFor();
    await p.getByRole('link', { name: 'Back to the original' }).click(); await p.locator('.recipe-variations .once-item').waitFor();
  } },
  { name: 'temporary variation not found', hash: '#/r/' + PASTA + '/once/gone' },
  { name: 'cook mode of a temporary variation', hash: '#/r/' + PASTA, login: true, act: async (p) => {
    await p.getByRole('button', { name: 'More actions' }).click(); await p.getByRole('menuitem', { name: 'Make a variation' }).click(); const d = p.getByRole('dialog'); await d.getByLabel('What should change?').fill('Less garlic.');
    await d.getByRole('button', { name: 'Use once' }).click(); await p.locator('.once-page .recipe-method li').first().waitFor();
    await p.getByRole('link', { name: 'Cook' }).click(); await p.locator('.cook-text').waitFor();
  } },
  { name: 'recipe, delete confirm', hash: '#/r/' + PASTA, login: true, act: async (p) => { await p.getByRole('button', { name: 'More actions' }).click(); await p.getByRole('menuitem', { name: 'Delete' }).click(); await p.getByRole('dialog').waitFor(); } },
  { name: 'recipe, stale', hash: '#/r/' + STALE },
  { name: 'recipe, a running timer in the dock', hash: '#/r/' + PASTA, act: async (p) => { await p.locator('.chip-timer').first().click(); await p.locator('.timer-item').waitFor(); } },
  { name: 'recipe not found', hash: '#/r/nope' },
  { name: 'account menu open', hash: '#/', login: true, act: async (p) => { await p.getByRole('button', { name: 'Menu, logged in as alice' }).click(); await p.getByRole('menu').waitFor(); } },
  { name: 'menu open, logged out', hash: '#/', act: async (p) => { await p.getByRole('button', { name: 'Menu', exact: true }).click(); await p.getByRole('menu').waitFor(); } },
  { name: 'Theme dialog (menu, logged out)', hash: '#/', act: async (p) => { await p.getByRole('button', { name: 'Menu', exact: true }).click(); await p.getByRole('menuitem', { name: 'Theme' }).click(); await p.getByRole('dialog', { name: 'Theme' }).waitFor(); } },
  { name: 'Open on phone on a recipe (the switch, the code and its name)', hash: '#/r/' + PASTA, act: async (p) => { await p.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor(); await p.getByRole('button', { name: 'Menu', exact: true }).click(); await p.getByRole('menuitem', { name: 'Open on phone' }).click(); await p.getByRole('dialog', { name: 'Open on your phone' }).getByRole('radiogroup').waitFor(); } },
  { name: 'Open on phone on the home page', hash: '#/', act: async (p) => { await p.getByRole('button', { name: 'Menu', exact: true }).click(); await p.getByRole('menuitem', { name: 'Open on phone' }).click(); await p.getByRole('dialog', { name: 'Open on your phone' }).waitFor(); } },
  { name: 'cook mode', hash: '#/r/' + PASTA + '/cook' },
  { name: 'cook mode, ingredients sheet', hash: '#/r/' + PASTA + '/cook', act: async (p) => { await p.getByRole('button', { name: 'Ingredients' }).click(); await p.getByRole('dialog').waitFor(); } },
  { name: 'Start a timer dialog (top bar)', hash: '#/r/' + PASTA, act: async (p) => { await p.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor(); await p.getByRole('button', { name: 'Start a timer' }).click(); await p.getByRole('dialog', { name: 'Start a timer' }).waitFor(); } },
  { name: 'Start a timer dialog with an error', hash: '#/', login: true, act: async (p) => {
    await p.getByRole('button', { name: 'Start a timer' }).click(); const d = p.getByRole('dialog', { name: 'Start a timer' });
    await d.getByLabel('Minutes').fill('1.5'); await d.getByRole('button', { name: 'Start', exact: true }).click(); await d.getByText('Whole numbers only.').waitFor(); } },
  { name: 'cook mode, Start a timer dialog', hash: '#/r/' + PASTA + '/cook', act: async (p) => { await p.getByRole('button', { name: 'Start a timer' }).click(); await p.getByRole('dialog', { name: 'Start a timer' }).waitFor(); } },
  { name: 'cook mode, done', hash: '#/r/' + PASTA + '/cook', act: async (p) => { await p.getByRole('button', { name: 'Next' }).click(); await p.getByRole('button', { name: 'Finish' }).click(); await p.getByRole('heading', { name: 'Done' }).waitFor(); } },
  { name: 'editor, edit', hash: '#/r/' + PASTA + '/edit', login: true },
  { name: 'editor, new with errors', hash: '#/new/type', login: true, act: async (p) => { await p.getByRole('button', { name: 'Save recipe' }).click(); await p.getByText('Add a title.').waitFor(); } },
  { name: 'editor, insert popover', hash: '#/new/type', login: true, act: async (p) => { await p.getByRole('button', { name: 'Ingredient' }).click(); await p.getByRole('dialog', { name: 'Insert an ingredient' }).waitFor(); } },
  // recipe quality: a draft's suggested labels (in the fields, and one as an "add" chip), Author, and the Suggestions list
  { name: 'editor, a draft with suggested labels and suggestions', hash: '#/new', login: true, act: async (p) => {
    await p.evaluate(() => { sessionStorage.setItem('simmer-pending-draft', JSON.stringify({ method: 'ai', model: 'M', warnings: [], sourceLabel: 'the text you pasted',
      draft: { title: 'PIZZA SAUCE', author: 'Grandma', servings_text: '2-3', tags: ['sweet'], categories: [], suggested_tags: ['quick', 'vegetarian'], suggested_categories: ['Dinner'], body: 'Add @tomato sauce{2 (15oz)}.\n' } })); location.hash = '#/new/type'; });
    // the suggestions are in the fields (marked, named in the notice); one is removed, so it is an "add" chip
    await p.locator('.chip-token.is-suggested').first().waitFor(); await p.locator('.draft-suggested').waitFor();
    await p.getByRole('button', { name: 'Remove tag quick' }).click();
    await p.locator('.suggest-chip').first().waitFor(); await p.locator('.suggestions').waitFor();
  } },
  { name: 'add', hash: '#/new', login: true },
  { name: 'add from a web address, error', hash: '#/new/url', login: true, act: async (p) => { await p.getByRole('button', { name: 'Get recipe' }).click(); await p.getByText('Paste the web address').waitFor(); } },
  { name: 'add from text', hash: '#/new/text', login: true },
  { name: 'add from a picture', hash: '#/new/picture', login: true },
  // phone only: there the link to the original is folded away (views/add.js originalLink)
  { name: 'add from a picture, the link to the original opened', hash: '#/new/picture', login: true, act: async (p) => { const s = p.locator('.draft-link-fold > summary'); if (await s.count()) await s.click(); } },
  { name: 'login', hash: '#/login' },
  { name: 'login, error', hash: '#/login', allowHttp: [401], act: async (p) => {
    await p.getByLabel('User name').fill('alice'); await p.getByLabel('Password').fill('wrong'); await p.getByRole('button', { name: 'Log in' }).click(); await p.locator('.login-error .banner').waitFor();
  } },
  { name: 'library', hash: '#/library' },
  { name: 'library, admin', hash: '#/library', login: true, admin: true },
  { name: 'not found', hash: '#/nowhere' },
  // recipe pictures (docs/IMAGES.md): the stub's picture collection
  { name: 'home with pictures and placeholders', hash: '#/', stub: PICS },
  { name: 'recipe with hero, strip and step pictures', hash: '#/r/' + PASTA, stub: PICS },
  { name: 'recipe, lightbox open', hash: '#/r/' + PASTA, stub: PICS, act: async (p) => { await p.getByRole('button', { name: 'Garlic Pasta, show larger' }).click(); await p.locator('.lightbox .pic.is-loaded').waitFor(); } },
  { name: 'recipe whose picture fails to load', hash: '#/r/winter-stew', stub: PICS },
  { name: 'cook mode with step pictures', hash: '#/r/' + PASTA + '/cook', stub: PICS, act: async (p) => { await p.getByRole('button', { name: 'Next' }).click(); await p.locator('.cook-step-pics').waitFor(); } },
  { name: 'editor with pictures', hash: '#/r/' + PASTA + '/edit', login: true, stub: PICS },
  { name: 'editor with an original picture', hash: '#/r/' + PASTA + '/edit', login: true, stub: PICS, act: async (p) => {
    await p.getByRole('button', { name: 'Move picture 1 to the original pictures' }).click();
    await p.getByRole('list', { name: 'Original pictures' }).locator('.pic.is-loaded').waitFor(); } },
  { name: 'recipe with original pictures', hash: '#/', stub: PICS, act: async (p, stub) => {
    const src = `---\ntitle: Card Bread\nimage: ${PIC.pic('bread')}\nsource_images:\n  - ${PIC.pic('pot')}\n  - ${PIC.pic('plated')}\n---\n\nMix @flour{500%g} and bake.\n`;
    stub.addRecipe(detailFromSource({ id: 'card-a11y', path: 'card-bread.cook', slug: 'card-bread', commit_sha: 'c0ffee', created_at: '2026-12-06T00:00:00Z' }, src));
    await p.evaluate(() => { location.hash = '#/r/card-a11y'; });
    await p.getByRole('region', { name: 'Original pictures' }).locator('.pic.is-loaded').first().waitFor(); } },
  { name: 'editor, a picture upload failed', hash: '#/new/type', login: true, allowHttp: [404, 413], act: async (p) => {
    await p.route('**/api/images', (r) => r.fulfill({ status: 413, contentType: 'application/json', body: JSON.stringify({ error: { code: 'payload_too_large', message: 'too large' } }) }));
    const b64 = await p.evaluate(() => { const c = document.createElement('canvas'); c.width = 300; c.height = 200; c.getContext('2d').fillRect(0, 0, 50, 50); return c.toDataURL('image/jpeg').split(',')[1]; });
    const [fc] = await Promise.all([p.waitForEvent('filechooser'), p.getByRole('button', { name: 'Add main picture' }).click()]);
    await fc.setFiles({ name: 'x.jpg', mimeType: 'image/jpeg', buffer: Buffer.from(b64, 'base64') });
    await p.getByRole('button', { name: 'Try uploading the main picture again' }).waitFor();
  } },
  // "Create a picture with AI" (docs/IMAGES.md, "Pictures made by AI"); `act` gets the stub to hold answers
  { name: 'recipe, offer to create a picture with AI', hash: '#/r/lemon-rice', login: true, stub: GEN },
  { name: 'recipe, a picture is being made', hash: '#/r/lemon-rice', login: true, stub: GEN, act: async (p, stub) => {
    stub.holdImageGen(); await p.getByRole('button', { name: 'Create a picture with AI' }).click(); await p.locator('.gen-wait').waitFor();
  } },
  { name: 'recipe, the picture made by AI in its dialog', hash: '#/r/lemon-rice', login: true, stub: GEN, act: async (p) => {
    await p.getByRole('button', { name: 'Create a picture with AI' }).click(); await p.locator('.gen-dialog .pic.is-loaded').waitFor();
  } },
  { name: 'recipe, the dialog making another picture', hash: '#/r/lemon-rice', login: true, stub: GEN, act: async (p, stub) => {
    await p.getByRole('button', { name: 'Create a picture with AI' }).click(); await p.locator('.gen-dialog .pic.is-loaded').waitFor();
    stub.holdImageGen(); await p.getByRole('button', { name: 'Try again' }).click(); await p.locator('.gen-dialog .gen-wait').waitFor();
  } },
  { name: 'recipe, a picture could not be made', hash: '#/r/lemon-rice', login: true, stub: GEN, allowHttp: [502], act: async (p, stub) => {
    stub.genNext.push({ status: 502, body: { error: { code: 'bad_gateway', message: 'failed' } } });
    await p.getByRole('button', { name: 'Create a picture with AI' }).click(); await p.locator('.gen-problem').waitFor();
  } },
  { name: 'recipe with a picture made by AI and its label', hash: '#/r/lemon-rice', login: true, stub: GEN, act: async (p) => {
    await p.getByRole('button', { name: 'Create a picture with AI' }).click(); await p.getByRole('button', { name: 'Use this picture' }).click();
    await p.locator('.recipe-hero-ai').waitFor(); await p.locator('.recipe-hero .pic.is-loaded').waitFor();
    await p.locator('#toasts .toast').waitFor(); // the success toast is checked too (its Dismiss button is 44px on phones)
  } },
  { name: 'editor, Create with AI available', hash: '#/new/type', login: true, stub: { imageGen: true } },
  { name: 'editor, no Create with AI (the feature is not there)', hash: '#/new/type', login: true, act: async (p) => { await p.getByRole('button', { name: 'Add main picture' }).waitFor(); } },
  // the menu and the rules (docs/ACCESS.md): the login wall, the pages that say "not available", the dialog
  { name: 'login wall of a private server', hash: '#/r/' + PASTA, stub: { access: { preset: 'private' } }, act: async (p) => { await p.getByRole('heading', { name: 'Log in', level: 1 }).waitFor(); } },
  { name: 'login wall, menu open', hash: '#/', stub: { access: { preset: 'private' } }, act: async (p) => { await p.getByRole('heading', { name: 'Log in', level: 1 }).waitFor(); await p.getByRole('button', { name: 'Menu', exact: true }).click(); await p.getByRole('menu').waitFor(); } },
  { name: 'a page that is switched off', hash: '#/new', stub: { access: { preset: 'kiosk' } }, act: async (p) => { await p.getByRole('heading', { name: 'Not available', level: 1 }).waitFor(); } },
  { name: 'kiosk with open adding, a visitor', hash: '#/', stub: { access: { preset: 'kiosk', levels: { add: 'anyone' } } }, act: async (p) => { await p.locator('.topbar .add-recipe').waitFor(); } },
  { name: 'menu open, administrator', hash: '#/', login: true, admin: true, act: async (p) => { await p.getByRole('button', { name: 'Menu, logged in as alice' }).click(); await p.getByRole('menu').waitFor(); } },
  // settings (People, Backup), the password dialogs, and Import
  // #/settings is the menu on a phone, and the menu next to the first section on a desktop
  { name: 'settings, administrator', hash: '#/settings', login: true, admin: true, stub: { accounts: PEOPLE, settings: { file: {}, restartPending: ['server.bind'] } }, act: async (p) => { await p.getByRole('navigation', { name: 'Settings sections' }).locator('.set-mark-dot').waitFor(); } },
  { name: 'settings, Shopping lists with Home Assistant and its lists', hash: '#/settings/shopping', login: true, admin: true, stub: DEST_HA, act: async (p) => { await p.locator('.dest-table').waitFor(); } },
  { name: 'settings, Shopping lists, CalDAV chosen and a failed test', hash: '#/settings/shopping', login: true, admin: true, stub: DEST_HA, allowHttp: [404], act: async (p) => {
    await p.getByRole('radio', { name: 'CalDAV tasks', exact: true }).check();
    await p.getByRole('textbox', { name: 'Server or calendar address' }).fill('https://refused.example.org/dav');
    await p.getByRole('button', { name: 'Test connection' }).click();
    await p.locator('.dest-test-result .banner').waitFor();
  } },
  { name: 'settings, Shopping lists, a webhook with its switches and the secret field', hash: '#/settings/shopping', login: true, admin: true, stub: DEST_WEBHOOK, act: async (p) => { await p.locator('.dest-table').waitFor(); } },
  { name: 'settings, Shopping lists, saving would stop syncing', hash: '#/settings/shopping', login: true, admin: true, stub: DEST_HA, act: async (p) => {
    await p.locator('.dest-table').waitFor();
    await p.getByRole('textbox', { name: 'Home Assistant address' }).fill('http://ha2.example.org:8123');
    await p.getByRole('button', { name: 'Save', exact: true }).click();
    await p.getByRole('dialog', { name: 'Stop syncing these lists?' }).waitFor();
  } },
  { name: 'settings, People', hash: '#/settings/people', login: true, stub: { accounts: PEOPLE }, act: async (p) => { await p.locator('.people-row').first().waitFor(); } },
  { name: 'settings, Backup', hash: '#/settings/backup', login: true, admin: true, act: async (p) => { await p.locator('.backup-block').first().waitFor(); } },
  { name: 'settings, Recently deleted', hash: '#/settings/deleted', login: true, admin: true,
    stub: { deleted: [
      { commit: '1'.repeat(40), path: 'soup.cook', source: '---\ntitle: Leek soup\n---\n\nSimmer @leeks{3}.\n' },
      { commit: '2'.repeat(40), path: 'cake.cook', source: '---\ntitle: Cake\n---\n\nBake.\n', deleted_by: null, op_type: null },
      { commit: '2'.repeat(40), path: 'pie.cook', source: '---\ntitle: Pie\n---\n\nBake.\n', deleted_by: null, op_type: null },
    ] }, act: async (p) => { await p.locator('.deleted-row').first().waitFor(); } },
  { name: 'settings, Logs', hash: '#/settings/logs', login: true, admin: true,
    stub: { logs: { dropped: 4, lines: [
      { level: 'info', target: 'simmer::server', message: 'listening' },
      { level: 'warn', target: 'simmer::drafts', message: 'video link took long', fields: { url: 'https://example.org/v/1' } },
      { level: 'error', target: 'simmer::routes', message: 'saving failed', fields: { uid: 'anna', error_id: 'ab12cd' } },
      { level: 'debug', target: 'simmer::index', message: 'index refreshed' },
    ] } }, act: async (p) => { await p.locator('.logs-line').first().waitFor(); await p.getByLabel('Show').selectOption('trace'); } },
  { name: 'settings, leaving a section with edits', hash: '#/settings/access', login: true, admin: true, act: async (p) => {
    await p.getByRole('region', { name: 'Who may do what' }).getByRole('combobox', { name: 'Add recipes' }).selectOption('admin');
    await p.evaluate(() => { location.hash = '#/settings/backup'; }); await p.getByRole('dialog', { name: 'Leave without saving?' }).waitFor();
  } },
  { name: 'settings, local accounts off', hash: '#/settings/people', login: true, admin: true, stub: { localAccounts: false }, allowHttp: [403], act: async (p) => { await p.locator('.people-off').waitFor(); } },
  { name: 'settings, add form with errors and a refusal', hash: '#/settings/people', login: true, stub: { accounts: PEOPLE }, allowHttp: [409], act: async (p) => {
    await p.locator('.people-row').first().waitFor();
    await p.locator('input[name=account-name]').fill('BO'); await p.locator('input[name=account-password]').fill('long enough 1'); await p.locator('input[name=account-password-again]').fill('long enough 1');
    await p.getByRole('button', { name: 'Add person' }).click(); await p.locator('.people-add .field-error, .people-add .banner').first().waitFor();
  } },
  { name: 'settings, set a password for someone', hash: '#/settings/people', login: true, stub: { accounts: PEOPLE }, act: async (p) => {
    await p.locator('.people-row[data-account=bo] .people-setpw').click(); await p.getByRole('dialog').waitFor();
  } },
  { name: 'settings, remove an account', hash: '#/settings/people', login: true, stub: { accounts: PEOPLE }, act: async (p) => {
    await p.locator('.people-row[data-account=bo] .people-remove').click(); await p.getByRole('alertdialog').or(p.getByRole('dialog')).waitFor();
  } },
  { name: 'change password, wrong current password', hash: '#/', login: true, stub: { accounts: PEOPLE }, allowHttp: [403], act: async (p) => {
    await p.getByRole('button', { name: 'Menu, logged in as alice' }).click(); await p.getByRole('menuitem', { name: 'Change password' }).click();
    const d = p.getByRole('dialog', { name: 'Change password' });
    await d.locator('input[name=current-password]').fill('not it at all'); await d.locator('input[name=new-password]').fill('another long one'); await d.locator('input[name=new-password-again]').fill('another long one');
    await d.getByRole('button', { name: 'Show the new password', exact: true }).click();
    await d.getByRole('button', { name: 'Change password' }).click(); await d.locator('.field-error').first().waitFor();
  } },
  { name: 'import, choosing files', hash: '#/import', login: true, act: async (p) => { await p.getByRole('button', { name: 'Choose files' }).waitFor(); } },
  { name: 'import, a refused file', hash: '#/import', login: true, act: async (p) => { await importFiles(p, [['notes.txt', 'x']]); await p.locator('.import-msg .banner').waitFor(); } },
  { name: 'import, preview with matches', hash: '#/import', login: true, admin: true, act: async (p, stub) => {
    stub.archives['b.zip'] = { kind: 'backup', manifest: { format: 'simmer-backup', version: 1, created_at: '2026-12-07T18:04:11Z', simmer_version: '0.1.0', counts: { recipes: 4, pictures: 2, definitions: 1 }, accounts: true }, accounts: true, pictures: 2,
      definitions: { tags: ['spicy'], categories: [], groups: [], conflicts: ['the tag "Baking" is written "baking" in this collection; kept as "baking"'] }, files: IMPORT_FILES.map(([name, text]) => ({ name: 'recipes/' + name, text })) };
    await importFiles(p, [['b.zip', 'PK']]); await p.locator('.import-item').first().waitFor();
  } },
  { name: 'import, both versions side by side', hash: '#/import', login: true, act: async (p) => {
    await importFiles(p, IMPORT_FILES); await p.locator('.import-compare').first().click(); await p.locator('.compare-pane .compare-text').nth(1).waitFor();
  } },
  { name: 'import, the collection changed', hash: '#/import', login: true, allowHttp: [409], act: async (p, stub) => {
    await importFiles(p, IMPORT_FILES); await p.locator('.import-item').first().waitFor();
    stub.resolve(PASTA).blob_sha = 'f'.repeat(40);
    await p.locator('.import-apply').click(); await p.locator('.import-error .banner').waitFor();
  } },
  { name: 'import, finished', hash: '#/import', login: true, act: async (p) => {
    await importFiles(p, IMPORT_FILES); await p.locator('.import-apply').click(); await p.locator('#import-result-title').waitFor();
  } },

  { name: 'Connect an AI assistant, administrator with a token', hash: '#/', login: true, admin: true, act: async (p) => {
    await p.getByRole('button', { name: 'Menu, logged in as alice' }).click(); await p.getByRole('menuitem', { name: 'Connect an AI assistant' }).click();
    const d = p.getByRole('dialog', { name: 'Connect an AI assistant' }); await d.locator('.mcp-setups').waitFor(); await d.getByText('Claude Desktop, Cursor and similar').click();
  } },
  { name: 'Connect an AI assistant, administrator without a token', hash: '#/', login: true, admin: true, stub: { mcpToken: null }, act: async (p) => {
    await p.getByRole('button', { name: 'Menu, logged in as alice' }).click(); await p.getByRole('menuitem', { name: 'Connect an AI assistant' }).click();
    await p.getByRole('dialog', { name: 'Connect an AI assistant' }).getByRole('button', { name: 'Generate a token' }).waitFor();
  } },
  { name: 'Connect an AI assistant, not an administrator', hash: '#/', login: true, act: async (p) => {
    await p.getByRole('button', { name: 'Menu, logged in as alice' }).click(); await p.getByRole('menuitem', { name: 'Connect an AI assistant' }).click();
    await p.getByRole('dialog', { name: 'Connect an AI assistant' }).locator('.mcp-note').waitFor();
  } },
  // sign-in with an account (OIDC): the two sections, and the shared token switched off
  { name: 'Connect an AI assistant, sign-in on, administrator with a token', hash: '#/', login: true, admin: true, stub: { oidc: { enabled: true, issuer: 'https://idp.example.org/' } }, act: async (p) => {
    await p.getByRole('button', { name: 'Menu, logged in as alice' }).click(); await p.getByRole('menuitem', { name: 'Connect an AI assistant' }).click();
    const d = p.getByRole('dialog', { name: 'Connect an AI assistant' }); await d.locator('.mcp-setups').waitFor(); await d.getByText('Claude Desktop, Cursor and similar').click();
  } },
  { name: 'Connect an AI assistant, sign-in on, the shared token switched off', hash: '#/', login: true, admin: true, stub: { oidc: { enabled: true, issuer: 'https://idp.example.org/', shared_token: false } }, act: async (p) => {
    await p.getByRole('button', { name: 'Menu, logged in as alice' }).click(); await p.getByRole('menuitem', { name: 'Connect an AI assistant' }).click();
    await p.getByRole('dialog', { name: 'Connect an AI assistant' }).locator('.mcp-token-off').waitFor();
  } },
  { name: 'Connect an AI assistant, sign-in on, not an administrator', hash: '#/', login: true, stub: { oidc: { enabled: true, issuer: 'https://idp.example.org/' } }, act: async (p) => {
    await p.getByRole('button', { name: 'Menu, logged in as alice' }).click(); await p.getByRole('menuitem', { name: 'Connect an AI assistant' }).click();
    await p.getByRole('dialog', { name: 'Connect an AI assistant' }).locator('.mcp-with-token .mcp-note').waitFor();
  } },
  // sign-in with an OIDC provider on the settings page (mcp_oidc_settings.test.cjs): the form
  { name: 'settings, AI assistants with sign-in and a test result', hash: '#/settings/mcp', login: true, admin: true, stub: { oidc: { enabled: true, issuer: 'https://idp.example.org/', groups_claim: 'groups', require_https: false } }, act: async (p) => {
    await p.locator('.cfg-oidc details summary').click();
    await p.getByRole('button', { name: 'Test the sign-in provider' }).click(); await p.locator('.cfg-oidc .cfg-test-result .banner').waitFor();
  } },
  { name: 'settings, AI assistants with sign-in off', hash: '#/settings/mcp', login: true, admin: true, act: async (p) => {
    await p.locator('.cfg-oidc').waitFor();
  } },
  { name: 'settings, AI assistants, sign-in switched on without an issuer (an error)', hash: '#/settings/mcp', login: true, admin: true, act: async (p) => {
    await p.getByRole('checkbox', { name: 'Let assistants sign in this way' }).check();
    await p.getByRole('button', { name: 'Save', exact: true }).click();
    await p.locator('[data-setting="mcp.oidc.issuer"] .field-error:not([hidden])').waitFor();
  } },
  { name: 'settings, AI assistants, switching the shared token off asks first', hash: '#/settings/mcp', login: true, admin: true, stub: { oidc: { enabled: true, issuer: 'https://idp.example.org/', resource: 'https://simmer.example.org/mcp', groups_claim: 'groups' } }, act: async (p) => {
    await p.getByRole('checkbox', { name: 'Keep the access token working beside sign-in' }).uncheck();
    await p.getByRole('button', { name: 'Save', exact: true }).click();
    await p.getByRole('dialog', { name: 'Switch the access token off without a test?' }).waitFor();
  } },
  // shopping lists (shopping.test.cjs)
  { name: 'shopping list', hash: '#/shopping', login: true, stub: SHOP, act: async (p) => { await p.locator('.shop-line').first().waitFor(); } },
  { name: 'shopping list, by recipe, after a tick (undo toast)', hash: '#/shopping', login: true, stub: SHOP, act: async (p) => {
    await p.getByRole('radio', { name: 'By recipe' }).click(); await p.getByRole('checkbox', { name: '1 cup heavy cream' }).click(); await p.locator('#toasts .toast').waitFor();
  } },
  { name: 'shopping list, typing an answer', hash: '#/shopping', login: true, stub: SHOP, act: async (p) => { await p.getByRole('button', { name: 'Type it' }).click(); await p.getByRole('textbox', { name: 'What to buy of onions' }).waitFor(); } },
  { name: 'shopping list, a line\'s sheet', hash: '#/shopping', login: true, stub: SHOP, act: async (p) => { await p.getByRole('button', { name: 'Change 1 cup heavy cream' }).click(); await p.getByRole('dialog').waitFor(); } },
  { name: 'shopping list, the list picker', hash: '#/shopping', login: true, stub: SHOP, act: async (p) => { await p.getByRole('button', { name: 'Choose a list' }).click(); await p.getByRole('menu').waitFor(); } },
  { name: 'shopping list, Send with a destination, for an administrator (Sync now, Set up in Settings)', hash: '#/shopping', login: true, admin: true, stub: DEST_HA, act: async (p) => { await p.getByRole('button', { name: 'Send' }).click(); await p.getByRole('menuitem', { name: 'Set up in Settings' }).waitFor(); } },
  { name: 'shopping list, Send with a destination that fails', hash: '#/shopping', login: true, stub: SHOP_DEST, act: async (p) => { await p.getByRole('button', { name: 'Send' }).click(); await p.getByRole('menu').waitFor(); } },
  { name: 'shopping list, read only', hash: '#/shopping', login: true, stub: { ...SHOP, access: { levels: { shopping_write: 'admin' } } }, act: async (p) => { await p.locator('.shop-line').first().waitFor(); } },
  { name: 'shopping list, empty', hash: '#/shopping/costco', login: true, stub: SHOP, act: async (p) => { await p.getByRole('heading', { name: 'Nothing to buy yet' }).waitFor(); } },
  { name: 'shopping lists switched off', hash: '#/shopping', login: true, act: async (p) => { await p.getByRole('heading', { name: 'Not available', level: 1 }).waitFor(); } },
  { name: 'staples and aisles', hash: '#/shopping/staples', login: true, stub: SHOP_FOODS, act: async (p) => { await p.locator('.staple').first().waitFor(); } },
  { name: 'staples and aisles, Aisle order', hash: '#/shopping/aisles', login: true, stub: SHOP_FOODS, act: async (p) => { await p.locator('.aisle').first().waitFor(); } },
  { name: 'staples and aisles, Aisle for each food with a new food typed', hash: '#/shopping/foods', login: true, stub: SHOP_FOODS, act: async (p) => { await p.locator('.food').first().waitFor(); await p.getByRole('searchbox', { name: 'Find a food' }).fill('smoke flakes'); await p.locator('.food-new').waitFor(); } },
  // recipes on a list (shopping_add.test.cjs)
  { name: 'recipe, Add to list dialog', hash: '#/r/garlic-pasta', login: true, stub: SHOP_ADD, act: async (p) => {
    await p.getByRole('button', { name: 'Add to list' }).click(); await p.locator('.shop-add-items').waitFor(); await p.waitForFunction(() => !document.querySelector('.shop-add-lines.is-updating'));
  } },
  { name: 'recipe, Add to list with ingredients expanded, a staple back and an answer typed', hash: '#/r/garlic-pasta', login: true, stub: SHOP_ADD, act: async (p) => {
    await p.getByRole('button', { name: 'Add to list' }).click(); await p.locator('.shop-add-items').waitFor();
    await p.getByRole('button', { name: 'Add its ingredients instead' }).click(); await p.locator('.shop-add-sub').waitFor();
    await p.waitForFunction(() => !document.querySelector('.shop-add-lines.is-updating'));
    await p.getByRole('button', { name: 'Add kosher salt (1 tsp) back' }).click();
    await p.getByRole('radio', { name: 'Type it:' }).check();
  } },
  { name: 'recipe, Add to list for a recipe on the list already, after the list changed', hash: '#/r/garlic-pasta', login: true, stub: { shopping: SHOP_ON, shoppingSeed: { ...SHOP_SAMPLE, offers: SHOP_ADD_SAMPLE.offers } }, allowHttp: [409], act: async (p, stub) => {
    await p.getByRole('button', { name: 'Add to list' }).click(); await p.locator('.shop-add-items').waitFor(); await p.waitForFunction(() => !document.querySelector('.shop-add-lines.is-updating'));
    stub.shopExpirePreviews(1); await p.locator('.shop-add-go').click(); await p.locator('.shop-add-lines .banner').waitFor();
  } },
  { name: 'recipe, Add to list after marking a staple (the notice with Undo)', hash: '#/r/garlic-pasta', login: true, stub: SHOP_ADD, act: async (p) => {
    await p.getByRole('button', { name: 'Add to list' }).click(); await p.locator('.shop-add-items').waitFor(); await p.waitForFunction(() => !document.querySelector('.shop-add-lines.is-updating'));
    await p.getByRole('button', { name: 'I always have tahini' }).click(); await p.locator('.shop-add-marked').waitFor(); await p.waitForFunction(() => !document.querySelector('.shop-add-lines.is-updating'));
  } },
  { name: 'shopping list, a line\'s sheet with "I always have this"', hash: '#/shopping', login: true, stub: SHOP, act: async (p) => {
    await p.getByRole('button', { name: 'Change 1 cup heavy cream' }).click(); await p.getByRole('dialog').getByRole('button', { name: 'I always have this' }).waitFor();
  } },
  { name: 'shopping list, a recipe\'s menu open', hash: '#/shopping', login: true, stub: SHOP, act: async (p) => { await p.getByRole('button', { name: 'Actions for Garlic Pasta' }).click(); await p.getByRole('menu', { name: 'Garlic Pasta' }).waitFor(); } },
  { name: 'shopping list, a recipe\'s servings', hash: '#/shopping', login: true, stub: SHOP, act: async (p) => {
    await p.getByRole('button', { name: 'Actions for Garlic Pasta' }).click(); await p.getByRole('menuitem', { name: 'Change servings…' }).click(); await p.getByRole('dialog').waitFor();
  } },
  { name: 'staples and aisles, read only', hash: '#/shopping/aisles', login: true, stub: { ...SHOP, access: { levels: { shopping_write: 'admin' } } }, act: async (p) => { await p.locator('.aisle').first().waitFor(); } },
  // the meal plan (meal_plan.test.cjs)
  { name: 'meal plan, the week', hash: '#/plan', login: true, stub: PLAN, fixedTime: PLAN_NOW, act: async (p) => { await planReady(p); } },
  { name: 'meal plan, the earlier days shown', hash: '#/plan', login: true, stub: PLAN, fixedTime: PLAN_NOW, act: async (p) => {
    await planReady(p); if (await p.locator('.plan-earlier').isVisible()) { await p.locator('.plan-earlier').click(); await p.locator('[data-entry-id="m1"]').waitFor(); }
  } },
  { name: 'meal plan, the More menu open', hash: '#/plan', login: true, stub: PLAN, fixedTime: PLAN_NOW, act: async (p) => {
    await planReady(p); await p.getByRole('button', { name: 'More' }).first().click(); await p.getByRole('menuitem', { name: 'Shift uncooked meals a day' }).waitFor();
  } },
  { name: 'meal plan, the shift asks where to stop', hash: '#/plan', login: true, stub: PLAN, fixedTime: PLAN_NOW, allowHttp: [409], act: async (p) => {
    await planReady(p); await p.getByRole('button', { name: 'More' }).first().click(); await p.getByRole('menuitem', { name: 'Shift uncooked meals a day' }).click();
    await p.getByRole('dialog', { name: 'Shift uncooked meals' }).waitFor();
  } },
  { name: 'meal plan, a shelf card\'s menu open', hash: '#/plan', login: true, stub: PLAN, fixedTime: PLAN_NOW, act: async (p) => {
    await planReady(p); await p.getByRole('button', { name: 'Actions for Lemon Rice' }).click(); await p.getByRole('menuitem', { name: 'Cooked today' }).waitFor();
  } },
  { name: 'meal plan, a card\'s Remove button with the keyboard focus', hash: '#/plan', login: true, stub: PLAN, fixedTime: PLAN_NOW, act: async (p) => {
    await planReady(p); await p.getByRole('button', { name: 'Remove Tomato Soup' }).focus(); await p.keyboard.press('Shift+Tab'); await p.keyboard.press('Tab');
  } },
  { name: 'meal plan, the picker of the shelf', hash: '#/plan', login: true, stub: PLAN, fixedTime: PLAN_NOW, act: async (p) => {
    await planReady(p); await p.getByRole('button', { name: 'Add to the shelf' }).locator('visible=true').click();
    await p.getByRole('dialog', { name: 'Add to the shelf' }).getByRole('heading', { name: 'Planned lately' }).waitFor();
  } },
  { name: 'meal plan, read only', hash: '#/plan', login: true, stub: { ...PLAN, access: { levels: { meal_plan_write: 'admin' } } }, fixedTime: PLAN_NOW, act: async (p) => { await planReady(p); } },
  { name: 'meal plan, a card\'s menu open', hash: '#/plan', login: true, stub: PLAN, fixedTime: PLAN_NOW, act: async (p) => {
    await p.getByRole('button', { name: 'Actions for Tomato Soup' }).click(); await p.getByRole('menu').waitFor();
  } },
  { name: 'meal plan, the Move dialog with the leftovers rule', hash: '#/plan', login: true, stub: PLAN, fixedTime: PLAN_NOW, act: async (p) => {
    await planReady(p); await p.locator('[data-entry-id="l1"] .plan-card-more').click(); await p.getByRole('menuitem', { name: 'Move…' }).click(); await p.getByRole('dialog').waitFor();
  } },
  { name: 'meal plan, Change servings', hash: '#/plan', login: true, stub: PLAN, fixedTime: PLAN_NOW, act: async (p) => {
    await p.getByRole('button', { name: 'Actions for Tomato Soup' }).click(); await p.getByRole('menuitem', { name: 'Change servings…' }).click(); await p.getByRole('dialog').waitFor();
  } },
  { name: 'meal plan, the picker of a day', hash: '#/plan', login: true, stub: PLAN, fixedTime: PLAN_NOW, act: async (p) => {
    await planReady(p);
    await p.getByRole('button', { name: 'Add to Thursday 17' }).locator('visible=true').click();
    await p.getByRole('dialog').getByRole('heading', { name: 'Planned lately' }).waitFor();
  } },
  { name: 'meal plan, the picker with a note', hash: '#/plan', login: true, stub: PLAN, fixedTime: PLAN_NOW, act: async (p) => {
    await planReady(p);
    await p.getByRole('button', { name: 'Add to Thursday 17' }).locator('visible=true').click();
    await p.getByRole('button', { name: 'A note instead' }).click(); await p.getByRole('textbox', { name: 'Note' }).fill('Eating out');
  } },
  // suggestions for the free days (meal_plan_suggest.test.cjs, stub-plan-suggest.cjs's own answer)
  { name: 'meal plan, the Suggest dialog', hash: '#/plan', login: true, stub: PLAN, fixedTime: PLAN_NOW, act: async (p) => {
    await planReady(p); await p.getByRole('button', { name: 'More' }).first().click(); await p.getByRole('menuitem', { name: 'Suggest meals for free days…' }).click();
    await p.getByRole('dialog', { name: 'Suggest meals' }).getByRole('button', { name: 'One vegetarian' }).click();
  } },
  { name: 'meal plan, waiting for suggestions', hash: '#/plan', login: true, stub: { ...PLAN, planSuggestMs: 1e9 }, fixedTime: PLAN_NOW, act: async (p) => {
    await planReady(p); await p.getByRole('button', { name: 'More' }).first().click(); await p.getByRole('menuitem', { name: 'Suggest meals for free days…' }).click();
    await p.getByRole('dialog', { name: 'Suggest meals' }).getByRole('button', { name: 'Suggest' }).click(); await p.locator('.plan-suggest-wait').waitFor();
  } },
  { name: 'meal plan, suggestion cards with Discard and Keep all', hash: '#/plan', login: true, stub: { ...PLAN, planSuggestMs: 0 }, fixedTime: PLAN_NOW, act: async (p) => {
    await planReady(p); await p.getByRole('button', { name: 'More' }).first().click(); await p.getByRole('menuitem', { name: 'Suggest meals for free days…' }).click();
    await p.getByRole('dialog', { name: 'Suggest meals' }).getByRole('button', { name: 'Suggest' }).click(); await p.locator('.plan-suggest-foot').waitFor();
  } },
  { name: 'meal plan, a new dish among the suggestion cards', hash: '#/plan', login: true, stub: { ...PLAN, planSuggestMs: 0 }, fixedTime: PLAN_NOW, act: async (p) => {
    await planReady(p); await p.getByRole('button', { name: 'More' }).first().click(); await p.getByRole('menuitem', { name: 'Suggest meals for free days…' }).click();
    const d = p.getByRole('dialog', { name: 'Suggest meals' });
    await d.getByRole('combobox', { name: 'Suggest' }).selectOption('also'); await d.getByRole('button', { name: 'Suggest' }).click();
    await p.locator('.plan-card.is-dish').locator('visible=true').first().waitFor();
  } },
  { name: 'meal plan, making the draft of a new dish', hash: '#/plan', login: true, stub: { ...PLAN, planSuggestMs: 0 }, fixedTime: PLAN_NOW, act: async (p, stub) => {
    await planReady(p); await p.getByRole('button', { name: 'More' }).first().click(); await p.getByRole('menuitem', { name: 'Suggest meals for free days…' }).click();
    const d = p.getByRole('dialog', { name: 'Suggest meals' });
    await d.getByRole('combobox', { name: 'Suggest' }).selectOption('also'); await d.getByRole('button', { name: 'Suggest' }).click();
    stub.holdDrafts();
    await p.locator('.plan-card.is-dish .plan-suggest-draft').locator('visible=true').first().click(); await p.locator('.plan-dish-wait').waitFor();
  } },
  { name: 'editor, the draft of a new dish with the meal it plans', hash: '#/plan', login: true, stub: { ...PLAN, planSuggestMs: 0 }, fixedTime: PLAN_NOW, act: async (p) => {
    await planReady(p); await p.getByRole('button', { name: 'More' }).first().click(); await p.getByRole('menuitem', { name: 'Suggest meals for free days…' }).click();
    const d = p.getByRole('dialog', { name: 'Suggest meals' });
    await d.getByRole('combobox', { name: 'Suggest' }).selectOption('also'); await d.getByRole('button', { name: 'Suggest' }).click();
    await p.locator('.plan-card.is-dish .plan-suggest-draft').locator('visible=true').first().click(); await p.locator('.editor-plan-target .banner').waitFor();
  } },
  { name: 'meal plan, the ideas behind Other', hash: '#/plan', login: true, stub: { ...PLAN, planSuggestMs: 0 }, fixedTime: PLAN_NOW, act: async (p) => {
    await planReady(p); await p.getByRole('button', { name: 'More' }).first().click(); await p.getByRole('menuitem', { name: 'Suggest meals for free days…' }).click();
    await p.getByRole('dialog', { name: 'Suggest meals' }).getByRole('button', { name: 'Suggest' }).click();
    await p.locator('.plan-suggest-other-btn').first().click(); await p.getByRole('button', { name: 'Ask for more ideas' }).waitFor();
  } },
  { name: 'meal plan, the picker with its own suggestions', hash: '#/plan', login: true, stub: { ...PLAN, planSuggestMs: 0 }, fixedTime: PLAN_NOW, act: async (p) => {
    await planReady(p); await p.getByRole('button', { name: 'Add to the shelf' }).locator('visible=true').click();
    await p.getByRole('button', { name: 'Suggest something for the shelf' }).click();
    await p.getByRole('dialog', { name: 'Suggest meals' }).getByRole('button', { name: 'Suggest' }).click();
    await p.getByRole('heading', { name: 'Suggested for the shelf' }).waitFor();
  } },
  { name: 'meal plan switched off', hash: '#/plan', login: true, act: async (p) => { await p.getByRole('heading', { name: 'Not available', level: 1 }).waitFor(); } },
  // the calendar feed's dialog (meal_plan_feed.test.cjs, MEAL_PLAN.md 14.7)
  { name: 'meal plan, the calendar feed dialog', hash: '#/plan', login: true, stub: { ...PLAN, mealPlan: { ...PLAN_ON, feed_enabled: true } }, fixedTime: PLAN_NOW, act: async (p) => {
    await planReady(p); await p.locator('.plan-more').click(); await p.getByRole('menuitem', { name: 'Calendar feed…' }).click();
    await p.locator('.plan-feed-add').waitFor();
  } },
  { name: 'recipe, Add to meal plan dialog', hash: '#/r/shakshuka', login: true, stub: PLAN, fixedTime: PLAN_NOW, act: async (p) => {
    await p.getByRole('button', { name: 'More' }).first().click(); await p.getByRole('menuitem', { name: 'Add to meal plan' }).click();
    await p.getByRole('dialog').getByRole('radio').first().waitFor();
  } },
  { name: 'meal plan, the week with Build shopping list', hash: PLAN_SHOP_HASH, login: true, stub: PLAN_SHOP, fixedTime: PLAN_SHOP_NOW, act: async (p) => { await planReady(p); await p.getByRole('button', { name: 'Build shopping list' }).waitFor(); } },
  { name: 'meal plan, Build shopping list, a first build with every line shown', hash: PLAN_SHOP_HASH, login: true, stub: PLAN_SHOP, fixedTime: PLAN_SHOP_NOW, act: async (p) => {
    await planBuildOpen(p); await p.getByRole('button', { name: 'Show every line' }).click();
  } },
  { name: 'meal plan, Build shopping list, an Update with recipes that come off, change, stay off and one added again', hash: PLAN_SHOP_HASH, login: true, stub: PLAN_UPDATE, fixedTime: PLAN_SHOP_NOW, act: async (p) => {
    await planBuildOpen(p); await p.getByRole('checkbox', { name: 'Add again: Winter Stew' }).check();
    await p.waitForFunction(() => document.querySelector('.shop-plan-row[data-entry-id="m1"]')?.dataset.action === 'add');
    await p.waitForFunction(() => !document.querySelector('.shop-add-lines.is-updating'));
  } },
  { name: 'meal plan, Build shopping list, two dates too far apart', hash: PLAN_SHOP_HASH, login: true, stub: PLAN_SHOP, fixedTime: PLAN_SHOP_NOW, act: async (p) => {
    await planBuildOpen(p); await p.getByRole('radio', { name: 'Dates…' }).click();
    await p.getByLabel('To', { exact: true }).fill('2027-02-01'); await p.locator('.shop-add-lines .banner').waitFor();
  } },
  { name: 'meal plan, Build shopping list, nothing to update', hash: PLAN_SHOP_HASH, login: true, stub: { ...PLAN_UPDATE, shoppingSeed: { lists: [{ id: 'groceries', name: 'Groceries', is_default: true,
    recipes: [{ id: 'lr-shak', recipe_id: 'shakshuka-1', recipe_title: 'Shakshuka', servings: 2, base_servings: 2, scale_factor: 1, plan_entry_id: 'm2', plan_day: '2026-12-16', item_ids: ['eggs'] }],
    items: [{ id: 'eggs', name: 'eggs', amount_text: '4', sources: [PLAN_SRC('lr-shak', 'Shakshuka', '4')] }] }] } }, fixedTime: PLAN_SHOP_NOW, act: async (p) => {
    await planBuildOpen(p); await p.getByRole('radio', { name: 'Dates…' }).click();
    await p.getByLabel('From', { exact: true }).fill('2026-12-16'); await p.getByLabel('To', { exact: true }).fill('2026-12-16');
    await p.locator('.banner', { hasText: 'Nothing to update' }).waitFor();
  } },
  { name: 'shopping list with recipes from the plan, by recipe', hash: '#/shopping', login: true, stub: PLAN_UPDATE, fixedTime: PLAN_NOW, act: async (p) => {
    await p.locator('.shop-plan-day-tag').first().waitFor(); await p.getByRole('radio', { name: 'By recipe' }).click();
  } },
  { name: 'settings, Meal plan', hash: '#/settings/meal-plan', login: true, admin: true, stub: { mealPlan: PLAN_ON }, act: async (p) => { await p.getByRole('combobox', { name: 'First day of the week' }).waitFor(); } },
  { name: 'editor, a picture is being made', hash: '#/r/bread/edit', login: true, stub: { imageGen: true }, act: async (p, stub) => {
    stub.holdImageGen(); await p.getByRole('button', { name: 'Create with AI' }).click(); await p.locator('.pics-main .gen-wait').waitFor();
  } },
  { name: 'editor, the main picture made by AI', hash: '#/r/bread/edit', login: true, stub: { imageGen: true }, act: async (p) => {
    await p.getByRole('button', { name: 'Create with AI' }).click(); await p.locator('.pics-main .pic.is-loaded').waitFor();
  } },
  { name: 'editor, a picture could not be made', hash: '#/new/type', login: true, stub: { imageGen: true }, allowHttp: [429], act: async (p, stub) => {
    await p.fill('input[name=title]', 'Soup');
    stub.genNext.push({ status: 429, body: { error: { code: 'busy', message: 'busy' } } });
    await p.getByRole('button', { name: 'Create with AI' }).click(); await p.locator('.pics-gen-msg .gen-problem').waitFor();
  } },
  { name: 'editor, the picture service refused the key', hash: '#/r/bread/edit', login: true, stub: { imageGen: true }, allowHttp: [502], act: async (p, stub) => {
    stub.genNext.push({ status: 502, body: { error: { code: 'picture_key_refused', message: 'the picture-making AI did not accept its API key, or none is set' } } });
    await p.getByRole('button', { name: 'Create with AI' }).click(); await p.locator('.pics-gen-msg .gen-problem').waitFor();
  } },
];

// every state is checked on a phone (the same checks plus the target sizes); on a desktop only
// these, one or two per screen layout
const DESKTOP_STATES = new Set(['home', 'home, logged in', 'home, select mode with two chosen', 'home, Remove dialog', 'recipe', 'recipe, logged in, More menu open', 'recipe, by weight, Weight options menu open with its note', 'temporary variation (Use once)', 'cook mode', 'Start a timer dialog (top bar)', 'Start a timer dialog with an error', 'editor, edit',
  'editor, new with errors', 'editor, a draft with suggested labels and suggestions', 'add', 'settings, administrator', 'settings, People', 'import, preview with matches', 'import, both versions side by side', 'add from a picture', 'login', 'library, admin',
  'home with pictures and placeholders', 'recipe with hero, strip and step pictures', 'editor with pictures', 'recipe, the picture made by AI in its dialog',
  'shopping list', 'shopping list, a line\'s sheet', 'staples and aisles', 'staples and aisles, Aisle order', 'staples and aisles, Aisle for each food with a new food typed', 'recipe, Add to list dialog', 'recipe, Add to list with ingredients expanded, a staple back and an answer typed', 'recipe, Add to list after marking a staple (the notice with Undo)', 'shopping list, a line\'s sheet with "I always have this"',
  'shopping list, a recipe\'s menu open', 'settings, Shopping lists with Home Assistant and its lists', 'settings, Shopping lists, CalDAV chosen and a failed test',
  'shopping list, Send with a destination, for an administrator (Sync now, Set up in Settings)',
  'settings, AI assistants with sign-in and a test result',
  'meal plan, the week', 'meal plan, a card\'s menu open', 'meal plan, a shelf card\'s menu open', 'meal plan, the More menu open', 'meal plan, the shift asks where to stop', 'meal plan, a card\'s Remove button with the keyboard focus', 'meal plan, the Move dialog with the leftovers rule', 'meal plan, the picker of a day', 'recipe, Add to meal plan dialog',
  'meal plan, the week with Build shopping list', 'meal plan, Build shopping list, a first build with every line shown',
  'meal plan, Build shopping list, an Update with recipes that come off, change, stay off and one added again', 'shopping list with recipes from the plan, by recipe',
  'meal plan, suggestion cards with Discard and Keep all']);
for (const st of STATES) {
  for (const phone of [true, false]) {
    if (!phone && !DESKTOP_STATES.has(st.name)) continue;
    test(`generic checks: ${st.name} (${phone ? 'phone, touch' : 'desktop'}, light and dark)`, () =>
      withPage({ hash: st.hash, login: st.login ? 'alice' : undefined, stub: { ...(st.admin ? { admins: ['alice'] } : {}), ...(st.stub || {}) }, allowHttp: st.allowHttp || [404], fixedTime: st.fixedTime,
        viewport: phone ? PHONE : { width: 1280, height: 800 }, context: phone ? { hasTouch: true } : {} }, async ({ page, stub }) => {
        await ready(page);
        if (st.act) { await st.act(page, stub); await settle(page); }
        const problems = [];
        for (const scheme of ['light', 'dark']) {
          await page.emulateMedia({ colorScheme: scheme });
          await settle(page);
          const p = await audit(page, { targets: phone, primary: PRIMARY });
          problems.push(...p.map((x) => `${scheme}: ${x}`));
        }
        assert.deepEqual(problems, []);
      }));
  }
}

// every focus stop shows a ring with 3:1, is not hidden under sticky parts, and Tab never sticks
const FOCUS_ROUTES = [
  ['#/', false], ['#/r/' + PASTA, false], ['#/r/' + PASTA + '/cook', false], ['#/new/type', true], ['#/r/' + PASTA + '/edit', true],
  ['#/new/url', true], ['#/new/picture', true], ['#/login', false], ['#/library', true], ['#/settings', true], ['#/import', true],
  ['#/shopping', true], ['#/shopping/staples', true], ['#/shopping/aisles', true], ['#/shopping/foods', true], ['#/plan', true],
];
// every route in light; in dark only these (the focus ring is one token per scheme)
const FOCUS_DARK = new Set(['#/', '#/r/' + PASTA, '#/r/' + PASTA + '/cook', '#/new/type', '#/shopping', '#/plan']);
for (const [hash, login] of FOCUS_ROUTES) {
  for (const scheme of ['light', 'dark']) {
    if (scheme === 'dark' && !FOCUS_DARK.has(hash)) continue;
    test(`focus is visible on every stop: ${hash} (${scheme})`, () =>
      withPage({ hash, login: login ? 'alice' : undefined, stub: { admins: ['alice'], ...SHOP, ...(hash === '#/plan' ? PLAN : {}) }, colorScheme: scheme,
        ...(hash === '#/plan' ? { fixedTime: PLAN_NOW, allowHttp: [404] } : {}) }, async ({ page }) => {
        await ready(page);
        assert.deepEqual(await focusAudit(page, { max: 140 }), []);
      }));
  }
}
// Settings → Shopping lists with a destination and its table (shopping_dest.test.cjs)
for (const scheme of ['light', 'dark']) {
  test(`focus is visible on every stop: #/settings/shopping with a destination (${scheme})`, () =>
    withPage({ hash: '#/settings/shopping', login: 'alice', stub: { admins: ['alice'], ...DEST_HA }, colorScheme: scheme }, async ({ page }) => {
      await ready(page);
      await page.locator('.dest-table').waitFor();
      assert.deepEqual(await focusAudit(page, { max: 200 }), []);
    }));
}
test('focus is visible on every stop at phone width (home, recipe, editor)', () =>
  withPage({ login: 'alice', viewport: PHONE, context: { hasTouch: true } }, async ({ page }) => {
    const problems = [];
    for (const hash of ['#/', '#/r/' + PASTA, '#/new/type']) {
      await page.evaluate((h) => { location.hash = h; }, hash);
      await page.waitForFunction((h) => document.documentElement.dataset.route && location.hash === h, hash);
      await ready(page);
      problems.push(...(await focusAudit(page, { max: 80 })).map((p) => `${hash}: ${p}`));
    }
    assert.deepEqual(problems, []);
  }));
for (const [hash, login] of [['#/', false], ['#/r/' + PASTA, false], ['#/r/' + PASTA + '/edit', true]]) {
  test(`focus is visible on every stop with pictures: ${hash}`, () =>
    withPage({ hash, login: login ? 'alice' : undefined, stub: PICS, allowHttp: [404] }, async ({ page }) => {
      await ready(page);
      assert.deepEqual(await focusAudit(page, { max: 140 }), []);
    }));
}
test('focus is visible on every stop with "Create a picture with AI": #/r/lemon-rice', () =>
  withPage({ hash: '#/r/lemon-rice', login: 'alice', stub: GEN, allowHttp: [404] }, async ({ page }) => {
    await ready(page);
    assert.deepEqual(await focusAudit(page, { max: 140 }), []);
  }));
test('focus is visible inside the AI picture dialog', () =>
  withPage({ hash: '#/r/lemon-rice', login: 'alice', stub: GEN }, async ({ page }) => {
    await ready(page);
    await page.getByRole('button', { name: 'Create a picture with AI' }).click();
    await page.locator('.gen-dialog .pic.is-loaded').waitFor();
    assert.deepEqual(await focusAudit(page, { max: 20 }), []);
  }));
test('focus is visible inside the lightbox', () =>
  withPage({ hash: '#/r/' + PASTA, stub: PICS }, async ({ page }) => {
    await ready(page);
    await page.getByRole('button', { name: 'Garlic Pasta, show larger' }).click();
    await page.getByRole('dialog').waitFor();
    assert.deepEqual(await focusAudit(page, { max: 20 }), []);
  }));
test('focus is visible inside an open sheet and a dialog', () =>
  withPage({ hash: '#/r/' + PASTA, login: 'alice' }, async ({ page }) => {
    await ready(page);
    await page.getByRole('button', { name: 'Scale' }).click();
    await page.getByRole('dialog').waitFor();
    assert.deepEqual(await focusAudit(page, { max: 30 }), []);
  }));

// ---- keyboard journeys ---------------------------------------------------------------------------

test('skip link: first Tab stop, visible when focused, moves focus into the page without touching the route', () =>
  withPage({ hash: '#/r/' + PASTA }, async ({ page }) => {
    await ready(page);
    await page.keyboard.press('Tab');
    assert.equal(await active(page), 'Skip to content');
    const box = await page.locator('.skip-link').boundingBox();
    assert.ok(box && box.y >= 0 && box.width > 20, 'the focused skip link is on screen');
    await page.keyboard.press('Enter');
    assert.equal(await page.evaluate(() => document.activeElement.id), 'main');
    assert.equal(await page.evaluate(() => location.hash), '#/r/' + PASTA);
    await page.keyboard.press('Tab');
    assert.ok(await page.evaluate(() => document.getElementById('main').contains(document.activeElement)), 'the next Tab is inside the page');
  }));

test('after each navigation the focus is on the new page heading and the title says where you are', () =>
  withPage({ hash: '#/' }, async ({ page }) => {
    await ready(page);
    const card = page.getByRole('link', { name: /^Garlic Pasta/ });
    await card.focus();
    await page.keyboard.press('Enter');
    await page.getByRole('heading', { level: 1, name: 'Garlic Pasta' }).waitFor();
    await page.waitForFunction(() => document.activeElement.tagName === 'H1');
    assert.equal(await page.title(), 'Garlic Pasta · Simmer');
    await page.getByRole('link', { name: 'Cook' }).focus();
    await page.keyboard.press('Enter');
    await page.waitForFunction(() => document.activeElement.tagName === 'H1' && document.title.startsWith('Cook: '));
    assert.equal(await page.title(), 'Cook: Garlic Pasta · Simmer');
    await page.getByRole('link', { name: 'Exit' }).focus();
    await page.keyboard.press('Enter');
    await page.waitForFunction(() => document.activeElement.tagName === 'H1' && document.title === 'Garlic Pasta · Simmer');
    await page.goBack();
    await page.waitForFunction(() => document.activeElement.tagName === 'H1' && document.title.startsWith('Cook: '));
  }));

test('no keyboard trap: Tab visits every focusable control of a page once and comes round again', () =>
  withPage({ hash: '#/r/' + PASTA, login: 'alice' }, async ({ page }) => {
    await ready(page);
    const expected = await page.evaluate(() => [...document.querySelectorAll('a[href], button:not([disabled]), input:not([disabled]):not([type=hidden]), select, textarea, summary, [tabindex="0"]')]
      // a radio group with a roving tabindex (segmented(): its unchecked radios have tabIndex -1) is one stop
      .filter((e) => e.getClientRects().length && e.tabIndex >= 0 && !e.closest('[hidden], [inert], .menu') && getComputedStyle(e).visibility !== 'hidden').length);
    const seen = new Set();
    let first = null;
    for (let i = 0; i < expected + 5; i++) {
      await page.keyboard.press('Tab');
      const key = await page.evaluate(() => { const a = document.activeElement; if (!a.dataset.k) a.dataset.k = Math.random().toString(36).slice(2); return a === document.body ? 'body' : a.dataset.k; });
      if (key === 'body') continue;
      if (first === null) first = key;
      else if (key === first) break;
      seen.add(key);
    }
    assert.equal(seen.size, expected, 'every control was reached');
  }));

test('recipe by keyboard: ingredient ticks, the ingredients toggle, timer chips and the dock', () =>
  withPage({ hash: '#/r/' + PASTA, viewport: PHONE, clock: true }, async ({ page }) => {
    await ready(page);
    const box = page.getByRole('checkbox', { name: '2 tbsp olive oil' });
    await box.focus();
    await page.keyboard.press('Space');
    assert.equal(await box.isChecked(), true);
    assert.equal(await page.locator('.tick-count').textContent(), '1 of 4 ticked');
    assert.equal(await page.locator('.tick-count').getAttribute('aria-live'), 'polite');
    const toggle = page.getByRole('button', { name: 'Hide ingredients' });
    assert.equal(await toggle.getAttribute('aria-expanded'), 'true');
    await toggle.focus();
    await page.keyboard.press('Enter');
    assert.equal(await page.getByRole('button', { name: 'Show ingredients' }).getAttribute('aria-expanded'), 'false');
    // a timer chip starts with Enter; the dock's buttons are reachable and named
    const chip = page.locator('.chip-timer').first();
    assert.equal(await chip.getAttribute('aria-label'), 'Start timer: 2 minutes');
    await chip.focus();
    await page.keyboard.press('Enter');
    await page.locator('.timer-item').waitFor();
    assert.match(await chip.getAttribute('aria-label'), /^Running: 2 minutes left of 2 minutes\. Pause$/);
    const dock = page.getByRole('region', { name: 'Timers' });
    assert.equal(await dock.getByRole('group').getAttribute('aria-label'), 'Timer Step 1, Garlic Pasta');
    assert.equal(await dock.locator('.timer-left .vh').textContent(), '2 minutes left', 'the time left is words for a screen reader');
    await page.keyboard.press('Tab');
    let guard = 0;
    while (!(await page.evaluate(() => !!document.activeElement.closest('#timer-dock'))) && guard++ < 40) await page.keyboard.press('Tab');
    assert.equal(await active(page), 'Pause: Step 1');
    await page.keyboard.press('Enter');
    assert.equal(await active(page), 'Resume: Step 1', 'the focus stays on the same control after the dock repaints');
    await page.keyboard.press('Tab'); await page.keyboard.press('Tab');
    assert.equal(await active(page), 'Cancel: Step 1');
    await page.keyboard.press('Enter');
    assert.equal(await page.locator('.timer-item').count(), 0);
    assert.equal(await page.evaluate(() => document.activeElement.tagName), 'H1', 'the focus goes to the heading, not lost');
  }));

test('home by keyboard: a filter pill is a link; the focus stays on it and the count is announced', () =>
  withPage({ hash: '#/' }, async ({ page }) => {
    await ready(page);
    const pill = page.getByRole('link', { name: 'Dinner 1' });
    await pill.focus();
    await page.keyboard.press('Enter');
    await page.waitForFunction(() => location.hash === '#/?category=Dinner');
    await page.getByText('1 recipe in Dinner').waitFor();
    assert.match(await active(page), /Dinner \(1\), active filter, remove/);
    assert.equal(await page.getByRole('status').filter({ hasText: '1 recipe in Dinner' }).count(), 1);
    await page.keyboard.press('Enter');
    await page.waitForFunction(() => location.hash === '#/');
    // the list's own count (the footer also says "3 recipes" once it has loaded)
    await page.locator('#main').getByText('3 recipes', { exact: true }).waitFor();
  }));

test('menus: arrow keys, Escape returns focus; a menu closes when the focus leaves it', () =>
  withPage({ hash: '#/r/' + PASTA, login: 'alice' }, async ({ page }) => {
    await ready(page);
    const more = page.getByRole('button', { name: 'More actions' });
    await more.focus();
    await page.keyboard.press('ArrowDown');
    await page.getByRole('menu').waitFor();
    assert.equal(await active(page), 'Make a variation');
    await page.keyboard.press('End');
    assert.equal(await active(page), 'Delete');
    await page.keyboard.press('Escape');
    assert.equal(await active(page), 'More actions');
    assert.equal(await more.getAttribute('aria-expanded'), 'false');
    await page.keyboard.press('Enter');
    await page.getByRole('menu').waitFor();
    await page.getByRole('button', { name: 'Scale' }).focus(); // e.g. a screen reader moving on
    assert.equal(await page.getByRole('menu').isVisible(), false);
    assert.equal(await more.getAttribute('aria-expanded'), 'false');
  }));

test('dialogs and sheets: focus inside and trapped, Escape closes, focus returns to the opener', () =>
  withPage({ hash: '#/r/' + PASTA, login: 'alice' }, async ({ page }) => {
    await ready(page);
    for (const name of ['Scale', 'Ask']) {
      const opener = page.getByRole('button', { name, exact: true });
      await opener.focus();
      await page.keyboard.press('Enter');
      const d = page.getByRole('dialog');
      await d.waitFor();
      for (let i = 0; i < 25; i++) {
        await page.keyboard.press(i % 5 === 4 ? 'Shift+Tab' : 'Tab');
        assert.ok(await page.evaluate(() => !!document.activeElement.closest('dialog[open]')), `${name}: Tab stays in the sheet`);
      }
      await page.keyboard.press('Escape');
      assert.equal(await d.count(), 0);
      assert.equal(await active(page), name, `${name}: the focus is back on the button`);
    }
    // a sheet opened from a menu (Make a variation, the menu's first item) returns to the menu button
    await page.getByRole('button', { name: 'More actions' }).focus();
    await page.keyboard.press('ArrowDown');
    await page.keyboard.press('Enter');
    const v = page.getByRole('dialog', { name: 'Make a variation' });
    await v.waitFor();
    for (let i = 0; i < 25; i++) {
      await page.keyboard.press(i % 5 === 4 ? 'Shift+Tab' : 'Tab');
      assert.ok(await page.evaluate(() => !!document.activeElement.closest('dialog[open]')), 'Make a variation: Tab stays in the sheet');
    }
    await page.keyboard.press('Escape');
    assert.equal(await v.count(), 0);
    assert.equal(await active(page), 'More actions', 'Make a variation: the focus is back on the menu button');
    // a confirm opened from a menu returns to the menu button
    await page.getByRole('button', { name: 'More actions' }).focus();
    await page.keyboard.press('ArrowUp');
    await page.keyboard.press('Enter');
    const c = page.getByRole('dialog', { name: /^Delete/ });
    await c.waitFor();
    assert.equal(await active(page), 'Cancel', 'a dangerous confirm starts on Cancel');
    await page.keyboard.press('Escape');
    assert.equal(await active(page), 'More actions');
  }));

test('cook mode by keyboard: Tab order, arrows move the step, progress and live region say where you are', () =>
  withPage({ hash: '#/r/' + PASTA + '/cook' }, async ({ page }) => {
    await ready(page);
    const bar = page.getByRole('progressbar', { name: 'Progress' });
    assert.equal(await bar.getAttribute('aria-valuetext'), 'Step 1 of 2');
    assert.equal(await page.getByRole('article', { name: 'Step 1 of 2' }).count(), 1);
    await page.keyboard.press('Tab'); // skip link (hidden chrome keeps it)
    const order = [];
    for (let i = 0; i < 7; i++) { await page.keyboard.press('Tab'); order.push(await active(page)); }
    assert.deepEqual(order.slice(0, 5), ['Exit', 'Start a timer', 'Ingredients', 'Start timer: 2 minutes', 'Next'], 'reading order; Previous is disabled on the first step');
    await page.locator('h1').focus();
    await page.keyboard.press('ArrowRight');
    assert.equal(await bar.getAttribute('aria-valuetext'), 'Step 2 of 2');
    assert.equal(await bar.getAttribute('aria-valuenow'), '2');
    assert.match(await page.locator('.cook [aria-live=polite]').textContent(), /^Step 2 of 2, Pasta\. Boil 200 g spaghetti/);
    await page.keyboard.press('ArrowRight');
    await page.getByRole('heading', { name: 'Done' }).waitFor();
    assert.match(await page.locator('.cook [aria-live=polite]').textContent(), /^Done\./);
    // the ingredients sheet: a checklist, Escape returns to its button
    await page.getByRole('button', { name: 'Ingredients' }).focus();
    await page.keyboard.press('Enter');
    const sheet = page.getByRole('dialog', { name: 'Ingredients' });
    await sheet.waitFor();
    assert.equal(await sheet.getByRole('checkbox').count(), 4);
    await page.keyboard.press('Escape');
    assert.equal(await active(page), 'Ingredients');
  }));

test('editor by keyboard: insert toolbar is one Tab stop with arrows; the popover inserts, Escape and Tab close it', () =>
  withPage({ hash: '#/new/type', login: 'alice' }, async ({ page }) => {
    await ready(page);
    const bar = page.getByRole('toolbar', { name: 'Insert into the steps' });
    const tabbable = await bar.locator('button').evaluateAll((bs) => bs.map((b) => b.tabIndex));
    assert.deepEqual(tabbable, [0, -1, -1, -1, -1, -1], 'one Tab stop (the last is Picture)');
    const steps = page.getByLabel('Steps', { exact: true });
    await steps.fill('Boil water.');
    await steps.press('End');
    await page.keyboard.press('Shift+Tab');
    assert.equal(await active(page), 'Ingredient');
    await page.keyboard.press('ArrowRight');
    assert.equal(await active(page), 'Cookware');
    assert.deepEqual(await bar.locator('button').evaluateAll((bs) => bs.map((b) => b.tabIndex)), [-1, 0, -1, -1, -1, -1], 'the Tab stop follows');
    assert.ok(await page.evaluate(() => getComputedStyle(document.activeElement).outlineStyle !== 'none'), 'the moved-to button shows its focus ring');
    await page.keyboard.press('ArrowLeft');
    await page.keyboard.press('Enter');
    const pop = page.getByRole('dialog', { name: 'Insert an ingredient' });
    await pop.waitFor();
    assert.equal(await page.evaluate(() => document.activeElement.labels[0].textContent), 'Name', 'the focus is in the popover');
    await page.keyboard.press('Enter');
    assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-invalid')), 'true', 'a missing name is marked on the field');
    assert.match(await page.evaluate(() => document.getElementById(document.activeElement.getAttribute('aria-describedby').split(' ').pop()).textContent), /Enter the ingredient\./);
    await page.keyboard.type('salt');
    await page.keyboard.press('Enter');
    assert.equal(await pop.count(), 0);
    assert.equal(await page.evaluate(() => document.activeElement.name), 'body', 'back in the text');
    assert.match(await steps.inputValue(), /@salt\{\}/);
    // Escape closes and returns to the button
    await page.keyboard.press('Shift+Tab');
    await page.keyboard.press('Enter');
    await pop.waitFor();
    await page.keyboard.press('Escape');
    assert.equal(await pop.count(), 0);
    assert.equal(await active(page), 'Ingredient');
    // Tab out of the popover closes it
    await page.keyboard.press('Enter');
    await pop.waitFor();
    for (let i = 0; i < 8 && await pop.count(); i++) await page.keyboard.press('Tab');
    assert.equal(await pop.count(), 0, 'leaving the popover closes it');
  }));

test('editor by keyboard: categories and tags are chip inputs; adding and removing is announced', () =>
  withPage({ hash: '#/new/type', login: 'alice' }, async ({ page }) => {
    await ready(page);
    const tags = page.getByRole('combobox', { name: 'Tags' });
    await tags.focus();
    await page.keyboard.type('quick');
    await page.keyboard.press('Enter');
    await page.waitForFunction(() => /Added tag quick\./.test(document.querySelector('[data-announcer=polite]')?.textContent || ''));
    await page.keyboard.type('spicy,');
    await page.waitForFunction(() => /Added tag spicy\./.test(document.querySelector('[data-announcer=polite]').textContent));
    await page.keyboard.press('Backspace');
    await page.waitForFunction(() => /Removed tag spicy\./.test(document.querySelector('[data-announcer=polite]').textContent));
    await page.keyboard.press('Shift+Tab');
    assert.equal(await active(page), 'Remove tag quick');
    await page.keyboard.press('Enter');
    await page.waitForFunction(() => /Removed tag quick\./.test(document.querySelector('[data-announcer=polite]').textContent));
    assert.equal(await page.evaluate(() => document.activeElement.labels[0].textContent), 'Tags', 'the focus is back in the field');
    assert.equal(await page.locator('.chip-token').count(), 0);
    const cats = page.getByRole('combobox', { name: 'Categories' });
    await cats.fill('Dinner');
    await cats.press('Enter');
    assert.equal(await page.getByRole('button', { name: 'Remove category Dinner' }).count(), 1);
  }));

test('editor on a phone: the Form | Preview switch is a radio group driven by the arrow keys', () =>
  withPage({ hash: '#/r/' + PASTA + '/edit', login: 'alice', viewport: PHONE }, async ({ page }) => {
    await ready(page);
    const group = page.getByRole('radiogroup', { name: 'Show' });
    const form = group.getByRole('radio', { name: 'Form' });
    assert.equal(await form.getAttribute('aria-checked'), 'true');
    await form.focus();
    await page.keyboard.press('ArrowRight');
    const preview = group.getByRole('radio', { name: 'Preview' });
    assert.equal(await preview.getAttribute('aria-checked'), 'true');
    assert.equal(await active(page), 'Preview');
    assert.equal(await page.getByRole('region', { name: 'Preview' }).isVisible(), true);
    assert.equal(await page.getByLabel('Title').isVisible(), false);
    await page.keyboard.press('Tab');
    assert.ok(await page.evaluate(() => !!document.activeElement.closest('.editor-preview') || !!document.activeElement.closest('.editor-bar')), 'Tab goes on into what is shown');
  }));

test('editor: the save status and the problem list are announced once, not on every key', () =>
  withPage({ hash: '#/new/type', login: 'alice' }, async ({ page }) => {
    await ready(page);
    const steps = page.getByLabel('Steps', { exact: true });
    await page.getByLabel('Title').fill('Soup');
    await page.locator('.editor-bar-status', { hasText: 'Unsaved changes' }).waitFor();
    await steps.fill('Cook @salt{1%tsp');  // an unclosed brace: one problem
    await page.locator('.lint .errors').waitFor();
    await page.evaluate(() => {
      window.__m = { bar: 0, lint: 0 };
      new MutationObserver(() => { window.__m.bar += 1; }).observe(document.querySelector('.editor-bar-status'), { childList: true, subtree: true, characterData: true });
      new MutationObserver(() => { window.__m.lint += 1; }).observe(document.querySelector('.lint'), { childList: true, subtree: true, characterData: true });
    });
    await steps.press('End');
    for (const ch of ' and more') { await page.keyboard.type(ch); await page.waitForTimeout(30); }
    await page.waitForTimeout(900); // the preview runs after the typing stops
    assert.deepEqual(await page.evaluate(() => window.__m), { bar: 0, lint: 0 });
    assert.equal(await page.locator('.editor-bar-status').getAttribute('role'), 'status');
  }));

test('errors are tied to their fields (aria-invalid, aria-describedby) and the focus goes there', () =>
  withPage({ hash: '#/new/type', login: 'alice' }, async ({ page }) => {
    await ready(page);
    await page.getByRole('button', { name: 'Save recipe' }).click();
    const title = page.getByLabel('Title');
    assert.equal(await page.evaluate(() => document.activeElement.name), 'title');
    assert.equal(await title.getAttribute('aria-invalid'), 'true');
    assert.match(await title.evaluate((t) => t.getAttribute('aria-describedby').split(' ').map((id) => document.getElementById(id).textContent).join(' ')), /Add a title\./);
    assert.equal(await page.getByLabel('Steps', { exact: true }).getAttribute('aria-invalid'), 'true');
    await title.fill('Soup');
  }).then(() => withPage({ hash: '#/login' }, async ({ page }) => {
    await ready(page);
    await page.getByRole('button', { name: 'Log in' }).click();
    const uid = page.getByLabel('User name');
    assert.equal(await uid.getAttribute('aria-invalid'), 'true');
    assert.match(await uid.evaluate((t) => document.getElementById(t.getAttribute('aria-describedby').split(' ').pop()).textContent), /Enter your user name\./);
    assert.equal(await page.evaluate(() => document.activeElement.name), 'uid');
    assert.equal(await page.locator('.login-error [role=alert]').count(), 1, 'said once, by the alert');
    assert.equal(await page.locator('.login-error[aria-live]').count(), 0);
    await uid.fill('alice');
    assert.equal(await uid.getAttribute('aria-invalid'), null, 'cleared when edited');
  })).then(() => withPage({ hash: '#/r/' + PASTA }, async ({ page }) => {
    await ready(page);
    await page.getByRole('button', { name: 'Scale' }).click();
    const d = page.getByRole('dialog');
    const servings = d.getByLabel('Servings', { exact: true });
    await servings.fill('0');
    await page.waitForFunction(() => document.querySelector('input[name=servings]').getAttribute('aria-invalid') === 'true');
    assert.match(await servings.evaluate((t) => t.getAttribute('aria-describedby').split(' ').map((id) => document.getElementById(id).textContent).join(' ')), /Enter a number of servings above 0\./);
    await servings.fill('6');
    await page.waitForFunction(() => document.querySelector('input[name=servings]').getAttribute('aria-invalid') === null);
  })));

test('add: while waiting the focus moves to Cancel and back; the elapsed time is not announced every second', () =>
  withPage({ hash: '#/new/url', login: 'alice', clock: true }, async ({ page, stub }) => {
    await ready(page);
    stub.draftDelayMs = 60_000;
    await page.getByLabel('Web address of the recipe').fill('https://example.com/soup');
    await page.getByRole('button', { name: 'Get recipe' }).focus();
    await page.keyboard.press('Enter');
    await page.getByRole('button', { name: 'Cancel' }).waitFor();
    assert.equal(await active(page), 'Cancel', 'the disabled button does not drop the focus');
    const slot = page.locator('.draft-status-slot');
    assert.equal(await slot.getAttribute('aria-live'), 'polite');
    const before = await slot.ariaSnapshot();
    await page.clock.runFor(5_000);
    assert.notEqual(await page.locator('.draft-clock').textContent(), '0:00', 'the clock runs for the eye');
    assert.equal(await slot.ariaSnapshot(), before, 'what a screen reader gets from the live region does not change with the clock');
    await page.keyboard.press('Enter'); // Cancel
    await page.getByText('Cancelled. Your web address is still here.').waitFor();
    assert.equal(await active(page), 'Get recipe', 'the focus is back on the button');
    await waitForRequests(stub, 'POST', '/api/recipes/draft', 1);
  }));

test('add from a picture by keyboard: the picker opens with Enter, added and removed pictures are announced', () =>
  withPage({ hash: '#/new/picture', login: 'alice' }, async ({ page }) => {
    await ready(page);
    const pick = page.getByRole('button', { name: 'Take a photo or choose a picture' });
    // Enter must make the page open its file input. Counted here rather than through Chromium's
    // file chooser event, which a slow machine (a 2-core CI runner) misses at times.
    await page.evaluate(() => {
      window.__filePicks = 0;
      const click = HTMLInputElement.prototype.click;
      HTMLInputElement.prototype.click = function () { if (this.type === 'file') { window.__filePicks++; return; } return click.call(this); };
    });
    await page.locator('.pick-btn:not([disabled])').waitFor();
    await pick.focus();
    assert.equal(await active(page), 'Take a photo or choose a picture', 'the picker has the focus');
    await page.keyboard.press('Enter');
    await page.waitForFunction(() => window.__filePicks === 1);
    await page.locator('input[name=draft-file]').setInputFiles({ name: 'card.png', mimeType: 'image/png', buffer: PNG_1PX });
    await page.locator('.thumb').waitFor();
    await page.waitForFunction(() => /^Picture added\. 1 of \d+\.$/.test(document.querySelector('[data-announcer=polite]')?.textContent || ''));
    const remove = page.getByRole('button', { name: 'Remove picture 1' });
    await remove.focus();
    await page.keyboard.press('Enter');
    await page.waitForFunction(() => document.querySelector('[data-announcer=polite]').textContent === 'Picture 1 removed.');
    assert.equal(await active(page), 'Take a photo or choose a picture', 'the focus goes to the picker when the list is empty');
    assert.equal(await page.getByRole('group', { name: 'Paste or drop a picture here' }).getAttribute('tabindex'), '0', 'the drop area can take the focus for a paste');
  }));

// ---- semantics a screen reader relies on -------------------------------------------------------

test('each screen reads top to bottom: landmarks, one h1, headings in order, named lists and regions', () =>
  withPage({ hash: '#/r/' + PASTA, login: 'alice' }, async ({ page }) => {
    await ready(page);
    const snap = await page.locator('body').ariaSnapshot();
    const order = ['link "Skip to content"', 'banner', 'search "Recipes"', 'main', 'heading "Garlic Pasta" [level=1]', 'list "About this recipe"', 'list "Categories and tags"',
      'link "Cook"', 'button "Scale"', 'button "Ask"', 'button "More actions"', 'heading "Ingredients" [level=2]', 'checkbox "2 tbsp olive oil"', 'heading "Cookware" [level=2]',
      'heading "Method" [level=2]', 'heading "Sauce" [level=3]', 'button "Start timer: 2 minutes"', 'note', 'heading "Pasta" [level=3]', 'contentinfo'];
    let at = 0;
    for (const want of order) {
      const i = snap.indexOf(want, at);
      assert.ok(i >= 0, `"${want}" comes after the previous item in:\n${snap}`);
      at = i;
    }
  }));

test('live regions: search count, toasts, home busy state', () =>
  withPage({ hash: '#/' }, async ({ page }) => {
    await ready(page);
    const count = page.locator('.result-count');
    assert.equal(await count.getAttribute('role'), 'status');
    assert.equal(await page.locator('#toasts').getAttribute('aria-live'), 'polite');
    // every search request is held until released; the page may show busy before the request
    // reaches this hook (a slow machine), so wait for one, then release them all
    const held = [];
    let open = false;
    await page.route('**/api/recipes?*', async (route) => {
      if (!open) await new Promise((r) => { held.push(r); });
      await route.continue();
    });
    await page.locator('#q').fill('pasta');
    await page.waitForFunction(() => document.querySelector('.home-results').getAttribute('aria-busy') === 'true');
    for (let i = 0; i < 150 && !held.length; i++) await page.waitForTimeout(100);
    assert.ok(held.length, 'the search request was sent');
    open = true;
    held.forEach((r) => r());
    await page.waitForFunction(() => !document.querySelector('.home-results').hasAttribute('aria-busy'));
    assert.equal(await count.textContent(), '1 recipe for “pasta”');
  }));

test('timing: a toast with an action stays until it is dismissed', () =>
  withPage({ clock: true }, async ({ page }) => {
    await ready(page);
    await page.evaluate(async () => {
      const ui = await import('/assets/js/core/ui.js');
      ui.toast('You are logged out.', { kind: 'info', action: { label: 'Log in', onClick: () => {} } });
      ui.toast('Recipe saved.');
    });
    await page.mouse.move(5, 5);
    await page.clock.runFor(60_000);
    assert.deepEqual(await page.locator('#toasts .toast-msg').allTextContents(), ['You are logged out.']);
  }));

// ---- zoom, reflow, text spacing, forced colours, reduced motion ----------------------------------

const TEXT_SPACING = '*,*::before,*::after{line-height:1.5!important;letter-spacing:.12em!important;word-spacing:.16em!important}p{margin-bottom:2em!important}';
function clipped() {
  const out = [];
  for (const e of document.querySelectorAll('body *')) {
    if (!e.getClientRects().length || e.closest('.vh, [aria-hidden=true], .skeleton, .card-text')) continue; // card descriptions are clamped by design; the recipe page has them in full
    if (![...e.childNodes].some((n) => n.nodeType === 3 && n.textContent.trim())) continue;
    const cs = getComputedStyle(e);
    if (cs.textOverflow === 'ellipsis' && e.scrollWidth > e.clientWidth + 1) out.push(`cut off: ${e.className} "${e.textContent.trim().slice(0, 30)}"`);
    if (['hidden', 'clip'].includes(cs.overflowX) && e.scrollWidth > e.clientWidth + 1) out.push(`clipped: ${e.className} "${e.textContent.trim().slice(0, 30)}"`);
    if (['hidden', 'clip'].includes(cs.overflowY) && e.scrollHeight > e.clientHeight + 1) out.push(`clipped: ${e.className} "${e.textContent.trim().slice(0, 30)}"`);
  }
  return out;
}
const REFLOW = [['#/', false], ['#/r/' + PASTA, false], ['#/r/' + PASTA + '/cook', false], ['#/new/type', true], ['#/r/' + PASTA + '/edit', true],
  ['#/new', true], ['#/new/url', true], ['#/new/text', true], ['#/new/picture', true], ['#/library', true], ['#/import', true],
  ['#/shopping', true], ['#/shopping/staples', true], ['#/shopping/aisles', true], ['#/shopping/foods', true]];
test('400% zoom (320px): no sideways scrolling and nothing cut off, also with text spacing overrides, a timer running', () =>
  withPage({ login: 'alice', viewport: { width: 320, height: 640 }, context: { bypassCSP: true }, stub: SHOP }, async ({ page }) => {
    const problems = [];
    for (const [hash] of REFLOW) {
      await page.evaluate((h) => { location.hash = h; }, hash);
      await page.waitForFunction((h) => location.hash === h, hash).catch((e) => { throw new Error('at ' + hash + ': ' + e.message); });
      await ready(page);
      if (hash === '#/r/' + PASTA) await page.locator('.chip-timer').first().click();
      for (const spacing of [false, true]) {
        const tag = spacing ? await page.addStyleTag({ content: TEXT_SPACING }) : null;
        await settle(page);
        const sw = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
        if (sw > 0) problems.push(`${hash}${spacing ? ' (spacing)' : ''}: scrolls sideways by ${sw}px`);
        problems.push(...(await page.evaluate(clipped)).map((p) => `${hash}${spacing ? ' (spacing)' : ''}: ${p}`));
        if (tag) await tag.evaluate((n) => n.remove());
      }
    }
    assert.deepEqual(problems, []);
  }));

// the login page, for a visitor who is not logged in (a logged-in one is sent on at once)
test('400% zoom (320px): the login page, also with text spacing overrides', () =>
  withPage({ hash: '#/login', viewport: { width: 320, height: 640 }, context: { bypassCSP: true } }, async ({ page }) => {
    await ready(page);
    await page.locator('input[type=password]').waitFor();
    const problems = [];
    for (const spacing of [false, true]) {
      const tag = spacing ? await page.addStyleTag({ content: TEXT_SPACING }) : null;
      await settle(page);
      const sw = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      if (sw > 0) problems.push(`${spacing ? '(spacing) ' : ''}scrolls sideways by ${sw}px`);
      problems.push(...(await page.evaluate(clipped)).map((p) => `${spacing ? '(spacing) ' : ''}${p}`));
      if (tag) await tag.evaluate((n) => n.remove());
    }
    assert.deepEqual(problems, []);
  }));

test('400% zoom (320px): Settings → Shopping lists with a destination, also with text spacing overrides', () =>
  withPage({ hash: '#/settings/shopping', login: 'alice', viewport: { width: 320, height: 640 }, context: { bypassCSP: true }, stub: { admins: ['alice'], ...DEST_HA } }, async ({ page }) => {
    await ready(page);
    await page.locator('.dest-table').waitFor();
    const problems = [];
    for (const spacing of [false, true]) {
      const tag = spacing ? await page.addStyleTag({ content: TEXT_SPACING }) : null;
      await settle(page);
      const sw = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      if (sw > 0) problems.push(`${spacing ? '(spacing) ' : ''}scrolls sideways by ${sw}px`);
      problems.push(...(await page.evaluate(clipped)).map((p) => `${spacing ? '(spacing) ' : ''}${p}`));
      if (tag) await tag.evaluate((n) => n.remove());
    }
    assert.deepEqual(problems, []);
  }));

test('reduced motion: transitions and animations are cut to nothing', () =>
  withPage({ hash: '#/r/' + PASTA, context: { reducedMotion: 'reduce' }, clock: true }, async ({ page }) => {
    await ready(page);
    await page.getByRole('button', { name: 'Start timer: 2 minutes' }).click();
    await page.clock.runFor(121_000);
    const chip = page.locator('.chip-timer.is-done').first();
    await chip.waitFor();
    const anim = await chip.evaluate((n) => { const cs = getComputedStyle(n); return [cs.animationDuration, cs.animationIterationCount, cs.transitionDuration]; });
    assert.deepEqual(anim, ['0.001s', '1', '0.001s']);
  }));
