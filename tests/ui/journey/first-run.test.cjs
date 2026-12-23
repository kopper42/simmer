'use strict';
// A new installation from its first start, against the production program and the production
// page (lib/journey-server.cjs: the release image or a `cargo build` binary, on an empty data
// directory, with no test hooks). One person's first evening with Simmer, in order:
//
//   setup       the setup code from the server's log, the quick setup screen (the database
//               chosen there: SQLite, or PostgreSQL when JOURNEY_DB_URL is set), shopping lists on
//   login       the real login form: a wrong password refused, the right one, log out, log in
//   create      a recipe typed in the editor, saved, shown, on Home
//   edit        the same recipe changed in the editor and shown changed
//   shopping    the recipe's ingredients through "Add to list", a line typed in
//   reload      everything still there after a reload
//   restart     the server stopped (SIGTERM) and started again on the same data: no setup screen,
//               no new setup code, the session, the recipe, the edit and the list kept; log out
//               and log in again with the password chosen at setup
//
// The steps share one browser context, as one person's browser would. A step does not start
// when an earlier one failed (it fails, saying so), so the first failure is the one to read.
// Run with tests/ui/run-journey.sh (docs/CI.md).
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const { chromium } = require('playwright');
const { journeyServer } = require('../lib/journey-server.cjs');
// the policy the UI suite runs under; the real server must send the same one (src/security_headers.rs)
const { CSP } = require('../lib/stub-server.cjs');

const ADMIN = 'admin';
const PASSWORD = 'journey: a long enough password';
const TITLE = 'Weeknight Red Lentil Soup';
const DB_URL = process.env.JOURNEY_DB_URL || null;
const LONG = 60000;   // setup (migrations, the sample recipes) and a restart on a slow runner

let server, browser, context, page;
let recipeUrl = null;
let failed = null;
const problems = [];
let allowHttp = new Set();

before(async () => {
  server = await journeyServer();
  browser = await chromium.launch({ headless: true });
  context = await browser.newContext({ baseURL: server.url, viewport: { width: 1280, height: 900 } });
  page = await context.newPage();
  page.setDefaultTimeout(20000);
  page.on('pageerror', (e) => problems.push('pageerror: ' + (e.stack || e.message)));
  page.on('console', (msg) => {
    if (msg.type() !== 'error') return;
    const m = msg.text().match(/^Failed to load resource: the server responded with a status of (\d+)/);
    if (m && allowHttp.has(m[1])) return;
    problems.push('console.error: ' + msg.text());
  });
  await page.addInitScript(() => {
    window.addEventListener('unhandledrejection', (e) => {
      const r = e.reason;
      console.error('unhandledrejection: ' + (r && r.stack ? r.stack : String(r)));
    });
  });
});

after(async () => {
  if (browser) await browser.close();
  if (server) await server.close();
});

/**
 * One step of the journey. `allow`: HTTP statuses the step provokes on purpose, whose Chromium
 * network lines are not counted as console errors. Page errors and console errors fail the step.
 */
function step(name, { allow = [], timeout = 4 * LONG } = {}, fn) {
  test(name, { timeout }, async () => {
    if (failed) assert.fail(`not run: the step "${failed}" failed`);
    problems.length = 0;
    allowHttp = new Set(allow.map(String));
    try {
      await fn();
      await page.waitForTimeout(50);
      assert.deepEqual(problems, [], 'page errors or console errors');
    } catch (e) {
      failed = name;
      e.message += (problems.length ? '\nPage problems seen:\n  ' + problems.join('\n  ') : '')
        + `\nServer log (start ${server.starts}), last lines:\n` + server.log().slice(-3000);
      throw e;
    }
  });
}

// ---- what a person does ---------------------------------------------------------------------

const ready = () => page.waitForFunction(() => document.documentElement.dataset.ready === 'true');
const menuButton = () => page.getByRole('banner').getByRole('button', { name: /^Menu(, logged in as .*)?$/ });
const loggedInAs = async () => {
  const label = await menuButton().getAttribute('aria-label') || await menuButton().textContent();
  const m = (label || '').match(/^Menu, logged in as (.+)$/);
  return m ? m[1] : null;
};
async function openMenu() {
  await menuButton().click();
  const menu = page.getByRole('menu', { name: 'Menu' });
  await menu.waitFor();
  return menu;
}
async function logIn(password = PASSWORD) {
  const menu = await openMenu();
  await menu.getByRole('menuitem', { name: 'Log in' }).click();
  await page.getByRole('heading', { name: 'Log in', level: 1 }).waitFor();
  await page.getByRole('textbox', { name: 'User name' }).fill(ADMIN);
  await page.getByRole('textbox', { name: 'Password' }).fill(password);
  await page.getByRole('button', { name: 'Log in' }).click();
}
async function logOut() {
  const menu = await openMenu();
  await menu.getByRole('menuitem', { name: 'Log out' }).click();
  await page.locator('#toasts .toast', { hasText: 'You are logged out.' }).waitFor();
  await page.getByRole('banner').getByRole('button', { name: 'Menu', exact: true }).waitFor();
}
async function goHome() {
  await page.getByRole('banner').getByRole('link', { name: 'Simmer, all recipes' }).click();
  await page.getByRole('heading', { name: 'Recipes', level: 1 }).waitFor();
}
/** The number of recipes Home says it shows. */
async function homeCount() {
  const status = page.getByRole('main').getByRole('status').filter({ hasText: /\d+ recipes?$/ });
  await status.waitFor();
  return Number((await status.textContent()).match(/(\d+) recipes?/)[1]);
}
const recipeCard = () => page.getByRole('list', { name: 'Recipes' }).getByRole('link').filter({ has: page.getByRole('heading', { name: TITLE, level: 2 }) });
/** The recipe page's ingredient list, one text per line. */
const ingredients = () => page.getByRole('main').getByRole('list').filter({ has: page.getByRole('checkbox') }).first().getByRole('listitem').allTextContents().then((t) => t.map((s) => s.trim()).sort());
async function openRecipe() {
  await goHome();
  await recipeCard().click();
  await page.getByRole('heading', { name: TITLE, level: 1 }).waitFor();
}
async function openList() {
  await page.getByRole('banner').getByRole('link', { name: 'Shopping list' }).click();
  await page.getByRole('heading', { name: 'Groceries', level: 1 }).waitFor();
}
/** The lines still to buy, as the list shows them. */
const listLines = () => page.getByRole('main').locator('.shop-line .shop-text').allTextContents().then((t) => t.map((s) => s.trim()).sort());
const WANT_LINES = ['1 l vegetable stock', '2 lemons', '300 g red lentils', '400 g chopped tomatoes'];
async function waitForLines(want = WANT_LINES) {
  let got;
  for (let i = 0; i < 100; i++) {
    got = await listLines();
    if (JSON.stringify(got) === JSON.stringify(want)) return;
    await page.waitForTimeout(100);
  }
  assert.deepEqual(got, want, 'the lines of the shopping list');
}
/** Everything the journey made is there: the edited recipe, on Home and on its page, and the list. */
async function checkEverything(count) {
  await goHome();
  assert.equal(await homeCount(), count, 'Home counts the sample recipes and the new one');
  await recipeCard().waitFor();
  await openRecipe();
  assert.equal(page.url(), recipeUrl, 'the recipe keeps its address');
  await page.getByText('Thick, lemony and ready in half an hour.').waitFor();
  assert.deepEqual(await ingredients(), ['1 l vegetable stock', '1 lemon', '300 g red lentils', '400 g chopped tomatoes']);
  await page.getByRole('heading', { name: 'Method', level: 2 }).waitFor();
  await page.getByText(/Squeeze in the juice of/).waitFor();
  await openList();
  await waitForLines();
  await page.getByRole('region', { name: 'Recipes on this list' }).getByRole('link', { name: TITLE }).waitFor();
}

/** The page's security headers as the server sends them; a CSP violation is a console error, which
 *  fails the step, so every step also proves that the page works under this policy. */
function assertPageHeaders(res) {
  const h = res.headers();
  assert.equal(h['content-security-policy'], CSP);
  assert.equal(h['x-content-type-options'], 'nosniff');
  assert.equal(h['x-frame-options'], 'DENY');
  assert.equal(h['referrer-policy'], 'same-origin');
}

// ---- the journey ----------------------------------------------------------------------------

step('setup: a new server shows the setup screen; the code from its log finishes setup', { allow: [503] }, async () => {
  await server.start();
  const code = await server.setupCode();
  const res = await page.goto('/');
  assertPageHeaders(res);
  await ready();
  await page.getByRole('heading', { name: 'Set up Simmer', level: 1 }).waitFor();
  assert.equal(await page.getByRole('banner').count(), 0, 'nothing of the app is shown before setup');

  await page.getByRole('textbox', { name: 'Setup code' }).fill(code);
  await page.getByRole('button', { name: 'Continue', exact: true }).click();
  await page.getByRole('region', { name: "The administrator's password" }).waitFor();
  const pw = page.getByRole('region', { name: "The administrator's password" });
  await pw.getByRole('textbox', { name: 'Password', exact: true }).fill(PASSWORD);
  await pw.getByRole('textbox', { name: 'Password, again' }).fill(PASSWORD);

  const db = page.getByRole('region', { name: 'Database' });
  if (DB_URL) {
    await db.getByRole('radio', { name: 'PostgreSQL' }).check();
    await db.getByRole('textbox', { name: 'PostgreSQL address' }).fill(DB_URL);
    await db.getByRole('button', { name: 'Test the database' }).click();
    // a database of its own, empty: the run must not meet the data of another
    await db.getByText(/holds no Simmer index yet/).first().waitFor({ timeout: LONG });
  } else {
    assert.equal(await db.getByRole('radio', { name: /SQLite/ }).isChecked(), true, 'SQLite is the default');
  }
  assert.equal(await page.getByRole('radio', { name: /On this server/ }).isChecked(), true, 'the recipes stay on this server');
  assert.equal(await page.getByRole('checkbox', { name: 'Add the sample recipes' }).isChecked(), true);
  await page.getByRole('checkbox', { name: 'Shopping lists' }).check();
  await page.getByRole('button', { name: 'Finish setup' }).click();

  await page.getByRole('heading', { name: 'Simmer is set up', level: 1 }).waitFor({ timeout: LONG });
  const report = page.getByRole('main').getByRole('list').first();
  assert.match(await report.textContent(), new RegExp(`Log in as ${ADMIN} with the password you chose`));
  assert.match(await report.textContent(), /Shopping lists are on/);
  assert.match(await report.textContent(), /12 sample recipes were added/);
  assert.equal(await page.getByText('Restart the server to finish').count(), 0, 'nothing waits for a restart');
  await server.waitForLog(/setup is finished/);

  await page.getByRole('button', { name: 'Open Simmer' }).click();
  await page.getByRole('heading', { name: 'Recipes', level: 1 }).waitFor();
  assert.equal(await homeCount(), 12);
  assert.equal(await loggedInAs(), null, 'setup does not log anyone in');
  assert.equal(await page.getByRole('banner').getByRole('link', { name: 'Add recipe' }).count(), 0);
});

step('login: the login form refuses a wrong password, takes the right one; log out; log in again', { allow: [401] }, async () => {
  await logIn('not the password at all');
  await page.getByRole('alert').filter({ hasText: /invalid username or password/ }).waitFor();
  assert.equal(await page.getByRole('heading', { name: 'Log in', level: 1 }).count(), 1, 'the form stays');
  await page.getByRole('textbox', { name: 'Password' }).fill(PASSWORD);
  await page.getByRole('button', { name: 'Log in' }).click();
  await page.getByRole('banner').getByRole('button', { name: `Menu, logged in as ${ADMIN}` }).waitFor();
  const menu = await openMenu();
  assert.match(await menu.textContent(), /admin\s*Administrator/);
  await page.keyboard.press('Escape');

  await logOut();
  assert.equal(await page.getByRole('banner').getByRole('link', { name: 'Add recipe' }).count(), 0, 'no Add recipe when logged out');

  await logIn();
  await page.getByRole('banner').getByRole('button', { name: `Menu, logged in as ${ADMIN}` }).waitFor();
  await page.getByRole('banner').getByRole('link', { name: 'Add recipe' }).waitFor();
});

step('create: a recipe typed in the editor is saved, opened and listed on Home', {}, async () => {
  await page.getByRole('banner').getByRole('link', { name: 'Add recipe' }).click();
  await page.getByRole('heading', { name: 'Add a recipe', level: 1 }).waitFor();
  await page.getByRole('link', { name: /^Type it in/ }).click();
  await page.getByRole('heading', { name: 'New recipe', level: 1 }).waitFor();
  await page.getByRole('textbox', { name: 'Title' }).fill(TITLE);
  await page.getByRole('textbox', { name: 'Description' }).fill('Thick and ready in half an hour.');
  await page.getByRole('textbox', { name: 'Servings' }).fill('4');
  await page.getByRole('textbox', { name: 'Steps' }).fill(
    'Simmer @red lentils{300%g} with @chopped tomatoes{400%g} in @vegetable stock{1%l} for ~{25%minutes}.\n\n'
    + 'Blend until smooth and season to taste.');
  await page.getByRole('region', { name: 'Preview' }).getByText('300 g red lentils').first().waitFor();
  await page.getByRole('button', { name: 'Save recipe' }).click();

  await page.getByRole('heading', { name: TITLE, level: 1 }).waitFor();
  recipeUrl = page.url();
  assert.match(recipeUrl, /#\/r\/[^/]+$/);
  assert.deepEqual(await ingredients(), ['1 l vegetable stock', '300 g red lentils', '400 g chopped tomatoes']);
  await page.getByRole('checkbox', { name: '300 g red lentils' }).waitFor();
  await page.getByRole('button', { name: 'Start timer: 25 minutes' }).waitFor();

  await goHome();
  assert.equal(await homeCount(), 13);
  await recipeCard().waitFor();
});

step('edit: the recipe changed in the editor is saved and shown changed', {}, async () => {
  await openRecipe();
  await page.getByRole('link', { name: 'Edit', exact: true }).click();
  await page.getByRole('heading', { name: 'Edit recipe', level: 1 }).waitFor();
  await page.waitForFunction((t) => document.querySelector('input[name=title]')?.value === t, TITLE);
  await page.getByRole('textbox', { name: 'Description' }).fill('Thick, lemony and ready in half an hour.');
  const steps = page.getByRole('textbox', { name: 'Steps' });
  await steps.fill((await steps.inputValue()).replace('Blend until smooth and season to taste.',
    'Blend until smooth. Squeeze in the juice of @lemon{1} and season to taste.'));
  await page.getByRole('button', { name: 'Save changes' }).click();

  await page.getByRole('heading', { name: TITLE, level: 1 }).waitFor();
  await page.getByText('Thick, lemony and ready in half an hour.').waitFor();
  assert.equal(page.url(), recipeUrl, 'the recipe keeps its address');
  await page.getByRole('checkbox', { name: '1 lemon' }).waitFor();
  assert.deepEqual(await ingredients(), ['1 l vegetable stock', '1 lemon', '300 g red lentils', '400 g chopped tomatoes']);
});

step('shopping: the recipe\'s ingredients through "Add to list", and a line typed in', {}, async () => {
  await page.getByRole('button', { name: 'Add to list' }).click();
  const dlg = page.getByRole('dialog', { name: 'Add to shopping list' });
  await dlg.waitFor();
  const add = dlg.getByRole('button', { name: /^Add \d+ items?$/ });
  await add.waitFor();
  // lemon is left for the line typed in below; the other three go on the list
  await dlg.getByRole('button', { name: 'Add 4 items' }).waitFor();
  await dlg.getByRole('checkbox', { name: /^1 lemon/ }).uncheck();
  await dlg.getByRole('button', { name: 'Add 3 items' }).click();
  await page.locator('#toasts .toast', { hasText: 'Added to Groceries.' }).waitFor();

  await openList();
  const input = page.getByRole('textbox', { name: 'Add an item' });
  await input.fill('2 lemons');
  await page.getByRole('main').getByRole('button', { name: 'Add', exact: true }).click();
  await page.waitForFunction(() => document.activeElement && document.querySelector('input[data-fkey="add"]')?.value === '');
  await waitForLines();
  await page.getByRole('region', { name: 'Recipes on this list' }).getByRole('link', { name: TITLE }).waitFor();
});

step('reload: the recipe, the edit and the list are all still there', {}, async () => {
  await page.reload();
  await ready();
  assert.equal(await loggedInAs(), ADMIN, 'still logged in after a reload');
  await checkEverything(13);
});

step('restart: the server starts again on the same data with no setup; everything is kept', { allow: [503, 502] }, async () => {
  const status = await server.stop();
  assert.equal(status, 0, 'the server stops cleanly on SIGTERM');
  await server.start();
  assert.doesNotMatch(server.log(), /setup code:|NOT SET UP/, 'no setup screen and no new setup code after setup');
  assertPageHeaders(await page.goto('/'));
  await ready();
  assert.equal(await page.getByRole('heading', { name: 'Set up Simmer' }).count(), 0);
  await page.getByRole('heading', { name: 'Recipes', level: 1 }).waitFor();
  assert.equal(await loggedInAs(), ADMIN, 'the session outlives the restart');
  await checkEverything(13);
  // the password chosen at setup still opens the door
  await logOut();
  await logIn();
  await page.getByRole('banner').getByRole('button', { name: `Menu, logged in as ${ADMIN}` }).waitFor();
  await openList();
  await waitForLines();
});
