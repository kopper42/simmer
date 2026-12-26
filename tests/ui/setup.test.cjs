'use strict';
// The first-run setup screen (views/setup.js, docs/SETUP_API.md): the setup code and its errors,
// the steps, the access presets, a setting fixed by the environment, the Test buttons, finishing
// (refused and accepted), and the accessibility of the screen. The stub answers with what the
// real server answered (lib/stub-setup.cjs).
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { SETUP_CODE } = require('./lib/stub-server.cjs');
const { audit, focusAudit } = require('./lib/a11y.cjs');
after(closeBrowser);

const PASSWORD = 'a long enough password';
const SETUP = { stub: { setup: {} }, allowHttp: [503] };
const withSetup = (setup, more = {}) => ({ ...SETUP, ...more, stub: { setup }, allowHttp: [503, ...(more.allowHttp || [])] });

const codeBox = (page) => page.getByRole('textbox', { name: 'Setup code' });
const step = (page) => page.locator('.setup-step:not([hidden])');
const stepId = (page) => step(page).getAttribute('data-step');
const next = (page) => step(page).getByRole('button', { name: 'Continue', exact: true }).click();
async function enterCode(page, code = SETUP_CODE) {
  await codeBox(page).fill(code);
  await page.getByRole('button', { name: 'Continue', exact: true }).click();
}
const quick = (page) => page.locator('.setup-quick-card');
const quickFinish = (page) => quick(page).getByRole('button', { name: 'Finish setup' });
/** Enter the code: the quick screen opens. */
async function openQuick(page) {
  await enterCode(page);
  await quick(page).waitFor();
}
async function fillQuickAdmin(page, a = PASSWORD, b = a) {
  await quick(page).locator('input[name=admin-password]').fill(a);
  await quick(page).locator('input[name=admin-password-again]').fill(b);
}
/** Enter the code and go on to the steps ("More options"). */
async function open(page) {
  await openQuick(page);
  await page.getByRole('button', { name: 'More options' }).click();
  await step(page).waitFor();
}
/** Go forward to a step, giving the administrator a password on the way. */
async function goTo(page, id) {
  for (let i = 0; i < 12 && (await stepId(page)) !== id; i++) {
    if ((await stepId(page)) === 'admin') await fillAdmin(page);
    await next(page);
  }
  assert.equal(await stepId(page), id);
}
async function fillAdmin(page, a = PASSWORD, b = a) {
  await step(page).locator('input[name=admin-password]').fill(a);
  await step(page).locator('input[name=admin-password-again]').fill(b);
}
const levels = (page) => page.locator('select.cfg-level').evaluateAll((all) => Object.fromEntries(all.map((s) => [s.name, s.value])));
const errorOf = (loc) => loc.evaluate((t) => (t.getAttribute('aria-describedby') || '').split(' ').filter(Boolean).map((id) => document.getElementById(id)).filter((n) => n && n.classList.contains('field-error') && !n.hidden).map((n) => n.textContent).join(' '));
const testResult = (page) => step(page).locator('.cfg-test-result, .cfg-field-result');

// ---- the code -----------------------------------------------------------------------------------

test('setup: a new server shows only the setup screen, which asks for the code and says where it is', () =>
  withPage(SETUP, async ({ page, stub }) => {
    assert.equal(await page.locator('html').getAttribute('data-chrome'), 'setup');
    assert.deepEqual(await page.getByRole('heading', { level: 1 }).allTextContents(), ['Set up Simmer']);
    assert.equal(await page.locator('.topbar').isVisible(), false, 'the app\'s own bar is not shown');
    const text = await page.locator('main').textContent();
    assert.match(text, /server's log/);
    assert.match(text, /docker logs/);
    assert.ok(await codeBox(page).evaluate((b) => b === document.activeElement), 'the code field has the focus');
    // nothing was asked with a code yet, and nothing else of the app was asked for
    assert.equal(stub.log.filter((r) => r.headers['x-setup-code']).length, 0);
    assert.deepEqual(stub.log.filter((r) => r.path.startsWith('/api/') && !['/api/me', '/api/setup/state'].includes(r.path)).map((r) => r.path), []);
  }));

test('setup: an empty code and a wrong code are refused with what to do; the right code opens the steps', () =>
  withPage({ ...SETUP, allowHttp: [503, 401] }, async ({ page, stub }) => {
    await page.getByRole('button', { name: 'Continue', exact: true }).click();
    assert.match(await errorOf(codeBox(page)), /Enter the setup code/);
    assert.equal(stub.log.filter((r) => r.headers['x-setup-code']).length, 0, 'an empty code is not sent');
    await enterCode(page, 'AAAA-BBBB-CCCC-DDDD');
    await page.waitForFunction(() => document.querySelector('input[name=setup-code]').getAttribute('aria-invalid') === 'true');
    assert.match(await errorOf(codeBox(page)), /That is not the setup code\. Copy it from the server's log/);
    assert.ok(await codeBox(page).evaluate((b) => b === document.activeElement));
    // lower case, spaces instead of dashes: the same code
    await enterCode(page, SETUP_CODE.toLowerCase().replace(/-/g, ' '));
    await quick(page).waitFor();
    assert.ok(await page.getByRole('heading', { level: 1, name: 'Set up Simmer' }).evaluate((h) => h === document.activeElement), 'the heading of the quick screen has the focus');
    // the code is kept in memory only
    const stored = await page.evaluate(() => JSON.stringify([{ ...localStorage }, { ...sessionStorage }, document.cookie]));
    assert.ok(!stored.toUpperCase().includes(SETUP_CODE.slice(0, 9)), 'the code is not in the browser\'s storage');
  }));

test('setup: too many wrong codes: the screen says how long to wait, and lets the code be entered again afterwards', () =>
  withPage(withSetup({ maxWrong: 2, blockSecs: 2 }, { allowHttp: [401, 429] }), async ({ page }) => {
    await enterCode(page, 'AAAA-BBBB-CCCC-DDD1');
    await page.waitForFunction(() => document.querySelector('input[name=setup-code]').getAttribute('aria-invalid') === 'true');
    await enterCode(page, 'AAAA-BBBB-CCCC-DDD2');
    await page.waitForFunction(() => document.querySelector('input[name=setup-code]').getAttribute('aria-invalid') === 'true');
    // the server now refuses every attempt for a while, the right code too
    await enterCode(page);
    const wait = page.locator('.banner', { hasText: 'Too many wrong codes' });
    await wait.waitFor();
    assert.match(await wait.textContent(), /Wait \d+ seconds?, then enter the code again/);
    assert.ok(await page.getByRole('button', { name: 'Continue', exact: true }).isDisabled());
    await page.locator('.banner', { hasText: 'You can enter the code again now.' }).waitFor({ timeout: 6000 });
    await enterCode(page);
    await quick(page).waitFor();
  }));

test('setup: a server that is set up in the meantime: the screen says so and offers to open Simmer', () =>
  withPage({ ...SETUP, allowHttp: [503, 410] }, async ({ page, stub }) => {
    await open(page);
    await goTo(page, 'database');
    // somebody else finished the setup: the setup routes answer 410 setup_finished from then on
    stub.opts.setup = null;
    await step(page).getByRole('button', { name: 'Test the database' }).click();
    await page.getByRole('heading', { name: 'This server is already set up' }).waitFor();
    await page.getByRole('button', { name: 'Open Simmer' }).click();
    await page.waitForFunction(() => document.documentElement.dataset.chrome !== 'setup' && document.documentElement.dataset.ready === 'true');
  }));

// ---- the quick screen ---------------------------------------------------------------------------

const ALL_FIXED = { fixed: { 'database.url': { value: 'postgres://u:never-shown@db/simmer', variable: 'SIMMER_DATABASE_URL_FILE' }, 'storage.repo_url': { value: 'file:///srv/recipes.git', variable: 'SIMMER_REPO_URL' } } };

test('setup quick: a password is all it takes; Finish sends what the steps would send with nothing changed', () =>
  withPage(SETUP, async ({ page, stub }) => {
    await openQuick(page);
    assert.deepEqual(await quick(page).locator('.setup-part').evaluateAll((all) => all.map((p) => p.dataset.part)), ['admin', 'database', 'store', 'features']);
    assert.deepEqual(await quick(page).getByRole('heading', { level: 2 }).allTextContents(), ['The administrator\'s password', 'Database', 'Recipe store', 'Features']);
    // the defaults: SQLite, and the store on this server
    assert.ok(await quick(page).getByRole('radio', { name: 'SQLite (recommended)' }).isChecked());
    assert.ok(await quick(page).getByRole('radio', { name: 'On this server (recommended)' }).isChecked());
    assert.equal(await quick(page).locator('input[name="database.url"]').isVisible(), false);
    assert.equal(await quick(page).locator('input[name="storage.repo_url"]').isVisible(), false);
    assert.equal(await quick(page).locator('.setup-fixed').count(), 0, 'nothing is fixed, so nothing says so');
    assert.equal(await quick(page).locator('input[name=quick-proxy]').count(), 0, 'no proxy was seen');
    assert.match(await quick(page).locator('.banner', { hasText: 'This page is on plain HTTP' }).textContent(), /travel unencrypted/);
    // nothing typed: the password is asked for, next to its field, and nothing is sent
    await quickFinish(page).click();
    assert.match(await errorOf(quick(page).locator('input[name=admin-password]')), /Enter a password/);
    await fillQuickAdmin(page, PASSWORD, PASSWORD + 'x');
    await quickFinish(page).click();
    assert.match(await errorOf(quick(page).locator('input[name=admin-password-again]')), /not the same/);
    assert.equal(stub.requests('POST', '/api/setup/finish').length, 0);
    await fillQuickAdmin(page);
    await quickFinish(page).click();
    await page.getByRole('heading', { name: 'Simmer is set up' }).waitFor();
    const sent = stub.finished.body;
    assert.deepEqual(Object.keys(sent).sort(), ['admin_password', 'samples', 'secrets', 'set', 'unset']);
    assert.equal(sent.admin_password, PASSWORD);
    assert.equal(sent.samples, true, 'a new repository gets the sample recipes unless the box is unticked');
    assert.deepEqual(sent.secrets, {});
    for (const k of ['database.url', 'storage.repo_url', 'server.public_origin']) assert.ok(!(k in sent.set) && !sent.unset.includes(k), `${k} is not sent`);
    assert.equal(sent.set['access.preset'], 'shared');
    assert.ok(!(await page.content()).includes(PASSWORD), 'the password is not left on the page');
  }));

test('setup quick: the sample recipes are ticked for a new repository; the answer says how many were added', () =>
  withPage(SETUP, async ({ page, stub }) => {
    await openQuick(page);
    const box = quick(page).getByRole('checkbox', { name: 'Add the sample recipes' });
    assert.ok(await box.isChecked(), 'ticked for a new repository');
    assert.equal(await box.evaluate((b) => document.getElementById(b.getAttribute('aria-describedby')).textContent),
      'Twelve recipes to explore the app with. They are tagged sample, so you can find them again later.');
    await fillQuickAdmin(page);
    await quickFinish(page).click();
    await page.getByRole('heading', { name: 'Simmer is set up' }).waitFor();
    assert.equal(stub.finished.body.samples, true);
    assert.equal(await page.locator('[data-report=samples]').textContent(), '12 sample recipes were added. They are tagged sample.');
  }));

test('setup quick: a repository with recipes leaves the sample recipes unticked, and unticked sends false', () =>
  withPage(withSetup({ existing: { repository: true } }), async ({ page, stub }) => {
    await openQuick(page);
    const box = quick(page).getByRole('checkbox', { name: 'Add the sample recipes' });
    assert.equal(await box.isChecked(), false);
    assert.match(await quick(page).locator('.setup-samples .hint').textContent(), /This repository already has recipes\.$/);
    await fillQuickAdmin(page);
    await quickFinish(page).click();
    await page.getByRole('heading', { name: 'Simmer is set up' }).waitFor();
    assert.equal(stub.finished.body.samples, false);
    assert.equal(await page.locator('[data-report=samples]').count(), 0, 'nothing to say when they were not asked for');
  }));

test('setup: the summary step has the same tick box as the quick screen, and a failed sample import does not fail setup', () =>
  withPage(withSetup({ samplesFail: 'the sample recipes were not added: the disk is full. Setup is finished; the Import page can add them later' }), async ({ page, stub }) => {
    await openQuick(page);
    await fillQuickAdmin(page);
    await quick(page).getByRole('checkbox', { name: 'Add the sample recipes' }).uncheck();
    await page.getByRole('button', { name: 'More options' }).click();
    await step(page).waitFor();
    await goTo(page, 'summary');
    const box = step(page).getByRole('checkbox', { name: 'Add the sample recipes' });
    assert.equal(await box.isChecked(), false, 'what was chosen on the quick screen stays');
    await box.check();
    await step(page).getByRole('button', { name: 'Finish setup' }).click();
    await page.getByRole('heading', { name: 'Simmer is set up' }).waitFor();
    assert.equal(stub.finished.body.samples, true);
    assert.match(await page.locator('[data-report=samples]').textContent(), /^The sample recipes were not added: the disk is full\. .*Import page can add them later/);
  }));

test('setup quick: "Features" has shopping lists and the meal plan, ticked, and the AI switch, unticked; Finish switches the two on', () =>
  withPage(SETUP, async ({ page, stub }) => {
    await openQuick(page);
    const features = quick(page).locator('.setup-part[data-part=features]');
    assert.deepEqual(await features.getByRole('checkbox').evaluateAll((all) => all.map((b) => [b.name, b.checked])),
      [['shopping', true], ['meal-plan', true], ['ai.enabled', false]]);
    const shop = features.getByRole('checkbox', { name: 'Shopping lists' });
    assert.match(await shop.evaluate((b) => document.getElementById(b.getAttribute('aria-describedby')).textContent), /^A shopping list for the household: .*in Settings later\.$/);
    // the features stand above the sample recipes
    assert.deepEqual(await quick(page).locator('.setup-features, .setup-samples').evaluateAll((all) => all.map((x) => x.dataset.part)), ['features', 'samples']);
    await fillQuickAdmin(page);
    await quickFinish(page).click();
    await page.getByRole('heading', { name: 'Simmer is set up' }).waitFor();
    const set = stub.finished.body.set;
    assert.equal(set['shopping.enabled'], true);
    assert.equal(set['meal_plan.enabled'], true);
    assert.equal(set['ai.enabled'], false);
    assert.equal(stub.shopping().enabled, true);
    assert.equal(stub.mealPlan().enabled, true);
    assert.match(await page.locator('[data-report=shopping]').textContent(), /^Shopping lists are on\./);
    assert.match(await page.locator('[data-report=meal-plan]').textContent(), /^The meal plan is on\./);
    assert.equal(await page.locator('[data-report=ai]').textContent(), 'The AI features are off. You can switch them on in Settings, under "AI features".');
  }));

test('setup quick: unticked, nothing about shopping lists or the meal plan is sent; the summary step has the same boxes', () =>
  withPage(SETUP, async ({ page, stub }) => {
    await openQuick(page);
    await fillQuickAdmin(page);
    await quick(page).getByRole('checkbox', { name: 'Shopping lists' }).uncheck();
    await page.getByRole('button', { name: 'More options' }).click();
    await step(page).waitFor();
    await goTo(page, 'summary');
    assert.equal(await step(page).getByRole('checkbox', { name: 'Shopping lists' }).isChecked(), false, 'what was chosen on the quick screen stays');
    const plan = step(page).getByRole('checkbox', { name: 'Meal plan' });
    assert.equal(await plan.isChecked(), true);
    await plan.uncheck();
    await page.getByRole('button', { name: 'Back to quick setup' }).click();
    assert.equal(await quick(page).getByRole('checkbox', { name: 'Meal plan' }).isChecked(), false, 'what was chosen on the summary step stays');
    await quickFinish(page).click();
    await page.getByRole('heading', { name: 'Simmer is set up' }).waitFor();
    const set = stub.finished.body.set || {};
    assert.ok(!('shopping.enabled' in set) && !('meal_plan.enabled' in set), JSON.stringify(set));
    assert.equal(stub.shopping().enabled, false);
    assert.equal(stub.mealPlan().enabled, false);
    assert.equal(await page.locator('[data-report=shopping], [data-report=meal-plan]').count(), 0);
  }));

test('setup quick: the AI switch says in one line what it is for, and "What does AI add?" opens the rest', () =>
  withPage(SETUP, async ({ page }) => {
    await openQuick(page);
    const ai = quick(page).locator('.setup-ai');
    const box = ai.getByRole('checkbox', { name: 'Use AI features' });
    assert.equal(await box.evaluate((b) => document.getElementById(b.getAttribute('aria-describedby')).textContent),
      'Ask about a recipe, turn photos, videos and web pages into recipes, get suggestions for the meal plan. Needs an AI service.');
    const about = ai.locator('details.cfg-ai-about');
    assert.equal(await about.evaluate((d) => d.open), false, 'folded away');
    assert.equal(await ai.locator('input[name="ai.base_url"]').isVisible(), false, 'nothing to fill in while it is unticked');
    // with the keyboard
    await about.locator('summary').focus();
    await page.keyboard.press('Enter');
    assert.equal(await about.evaluate((d) => d.open), true);
    assert.equal(await about.locator('li').count(), 5);
    assert.match(await about.textContent(), /a hosted provider, which asks for a key and may charge, or a model you run yourself/);
    assert.equal(await ai.locator('input[name="ai.base_url"]').isVisible(), false, 'opening the explanation switches nothing on');
  }));

test('setup quick: ticked, the AI switch opens the endpoint and the models here; Finish asks for what is missing and sends them', () =>
  withPage(SETUP, async ({ page, stub }) => {
    await openQuick(page);
    await fillQuickAdmin(page);
    const ai = quick(page).locator('.setup-ai');
    await ai.getByRole('checkbox', { name: 'Use AI features' }).check();
    for (const k of ['ai.base_url', 'ai.api_key', 'ai.model', 'ai.vision_model']) assert.ok(await ai.locator(`input[name="${k}"]`).isVisible(), `${k} is asked`);
    assert.equal(await ai.locator('.cfg-features').isVisible(), false, 'what the AI is used for is left to its step');
    // ticked with nothing filled in: the address is asked for here, and nothing is sent
    await quickFinish(page).click();
    assert.match(await errorOf(ai.locator('input[name="ai.base_url"]')), /Enter the address of the AI endpoint, or switch the AI features off/);
    assert.equal(stub.requests('POST', '/api/setup/finish').length, 0);
    assert.ok(await quick(page).isVisible(), 'the quick screen stays');
    await ai.locator('input[name="ai.base_url"]').fill('http://ai.example.org:8080/v1');
    await ai.locator('input[name="ai.api_key"]').fill('sk-typed-here');
    await ai.locator('input[name="ai.model"]').fill('my-model');
    await ai.getByRole('button', { name: 'Test Model', exact: true }).click();
    await ai.locator('.cfg-test-result, .cfg-field-result').locator('.banner', { hasText: 'The test passed' }).waitFor();
    // the same panel stands on the AI step, with what was typed and with what the AI is used for
    await page.getByRole('button', { name: 'More options' }).click();
    await step(page).waitFor();
    await goTo(page, 'ai');
    assert.equal(await step(page).locator('input[name="ai.model"]').inputValue(), 'my-model');
    assert.ok(await step(page).locator('.cfg-features').isVisible());
    await page.getByRole('button', { name: 'Back to quick setup' }).click();
    assert.equal(await ai.locator('input[name="ai.model"]').inputValue(), 'my-model');
    await quickFinish(page).click();
    await page.getByRole('heading', { name: 'Simmer is set up' }).waitFor();
    const sent = stub.finished.body;
    assert.equal(sent.set['ai.enabled'], true);
    assert.equal(sent.set['ai.base_url'], 'http://ai.example.org:8080/v1');
    assert.equal(sent.set['ai.model'], 'my-model');
    assert.equal(sent.secrets['ai.api_key'], 'sk-typed-here');
    assert.equal(await page.locator('[data-report=ai]').textContent(), 'The AI features are on.');
    assert.ok(!(await page.content()).includes('sk-typed-here'), 'the key is not left on the page');
  }));

test('setup quick: shopping lists given by a variable are not offered', () =>
  withPage(withSetup({ fixed: { 'shopping.enabled': { value: true, variable: 'SIMMER_SHOPPING_ENABLED' } } }), async ({ page, stub }) => {
    await openQuick(page);
    assert.equal(await quick(page).getByRole('checkbox', { name: 'Shopping lists' }).count(), 0);
    assert.equal(await quick(page).getByRole('checkbox', { name: 'Meal plan' }).isChecked(), true, 'the others are still offered');
    await fillQuickAdmin(page);
    await quickFinish(page).click();
    await page.getByRole('heading', { name: 'Simmer is set up' }).waitFor();
    assert.ok(!('shopping.enabled' in stub.finished.body.set));
  }));

test('setup quick: PostgreSQL opens its address and Test; a git repository opens the whole store panel', () =>
  withPage(SETUP, async ({ page, stub }) => {
    await openQuick(page);
    await fillQuickAdmin(page);
    await quick(page).getByRole('radio', { name: 'PostgreSQL' }).check();
    const address = quick(page).locator('input[name="database.url"]');
    await address.waitFor();
    // the address is needed, for Test and for Finish
    await quickFinish(page).click();
    assert.match(await errorOf(address), /Enter the address of the PostgreSQL database, or choose SQLite/);
    assert.equal(stub.requests('POST', '/api/setup/finish').length, 0);
    await address.fill('postgres://simmer:secret-word@db.example.org/simmer');
    await quick(page).getByRole('button', { name: 'Test the database' }).click();
    await quick(page).locator('.setup-part[data-part=database] .cfg-test-result .banner').waitFor();
    assert.deepEqual(stub.requests('POST', '/api/setup/test/database').at(-1).body, { kind: 'postgres', url: 'postgres://simmer:secret-word@db.example.org/simmer' });

    await quick(page).getByRole('radio', { name: 'On a git server' }).check();
    const store = quick(page).locator('.setup-part[data-part=store]');
    for (const k of ['storage.repo_url', 'storage.repo_branch', 'storage.ssh_key', 'storage.known_hosts']) assert.ok(await store.locator(`input[name="${k}"]`).isVisible(), `${k} is asked`);
    await store.locator('details > summary', { hasText: 'More settings' }).click();
    for (const k of ['storage.recipes_subdir', 'storage.author_name', 'storage.author_email']) assert.ok(await store.locator(`input[name="${k}"]`).isVisible(), `${k} is asked`);
    assert.ok(await store.getByRole('button', { name: 'Test the recipe store' }).isVisible());
    await quickFinish(page).click();
    assert.match(await errorOf(store.locator('input[name="storage.repo_url"]')), /Enter the git address/);
    await store.locator('input[name="storage.repo_url"]').fill('ssh://git@git.example.org/me/recipes.git');
    await store.locator('input[name="storage.ssh_key"]').fill('/data/ssh/id_ed25519');
    // a git store may have recipes already: the sample recipes are unticked once an address is in
    const samples = quick(page).getByRole('checkbox', { name: 'Add the sample recipes' });
    assert.equal(await samples.isChecked(), false, 'unticked for a git store');
    assert.match(await quick(page).locator('.setup-samples .hint').textContent(), /The recipe store is on a git server, which may have recipes already\.$/);
    await quickFinish(page).click();
    await page.getByRole('heading', { name: 'Simmer is set up' }).waitFor();
    const sent = stub.finished.body;
    assert.equal(sent.samples, false);
    assert.deepEqual(sent.secrets, { 'database.url': 'postgres://simmer:secret-word@db.example.org/simmer' });
    assert.equal(sent.set['storage.repo_url'], 'ssh://git@git.example.org/me/recipes.git');
    assert.equal(sent.set['storage.ssh_key'], '/data/ssh/id_ed25519');
  }));

test('setup quick: what the environment fixes is not asked: one line says so, and only the password is left', async () => {
  await withPage(withSetup({ fixed: { 'database.url': ALL_FIXED.fixed['database.url'] } }), async ({ page, stub }) => {
    await openQuick(page);
    assert.deepEqual(await quick(page).locator('.setup-part').evaluateAll((all) => all.map((p) => p.dataset.part)), ['admin', 'store', 'features']);
    assert.equal(await quick(page).getByRole('radio', { name: 'PostgreSQL' }).count(), 0);
    assert.equal(await quick(page).getByRole('button', { name: 'Test the database' }).count(), 0);
    const line = quick(page).locator('.setup-fixed [data-fixed=database]');
    assert.equal((await line.textContent()).trim(), 'Database: set by the environment (SIMMER_DATABASE_URL_FILE).');
    assert.ok(!(await page.content()).includes('never-shown'), 'the address of the database is a secret');
    await fillQuickAdmin(page);
    await quickFinish(page).click();
    await page.getByRole('heading', { name: 'Simmer is set up' }).waitFor();
    const sent = stub.finished.body;
    assert.ok(!('database.url' in sent.secrets) && !('database.url' in sent.set) && !sent.unset.includes('database.url'));
  });
  // the database and the store both from variables: the password, and nothing else
  await withPage(withSetup(ALL_FIXED), async ({ page, stub }) => {
    await openQuick(page);
    assert.deepEqual(await quick(page).locator('.setup-part').evaluateAll((all) => all.map((p) => p.dataset.part)), ['admin', 'features']);
    assert.equal(await quick(page).getByRole('radio').count(), 0);
    assert.deepEqual((await quick(page).locator('.setup-fixed li').allTextContents()).map((t) => t.trim()), [
      'Database: set by the environment (SIMMER_DATABASE_URL_FILE).',
      'Recipe store: on this server (file:///srv/recipes.git), set by the environment (SIMMER_REPO_URL).',
    ]);
    await fillQuickAdmin(page);
    await quickFinish(page).click();
    await page.getByRole('heading', { name: 'Simmer is set up' }).waitFor();
    const sent = stub.finished.body;
    assert.equal(sent.admin_password, PASSWORD);
    assert.ok(!Object.keys(sent.set).some((k) => k.startsWith('storage.') || k.startsWith('database.')), JSON.stringify(sent.set));
  });
  // no administrator to make either: nothing is asked, and no password is sent
  await withPage(withSetup({ ...ALL_FIXED, adminNeeded: false }), async ({ page, stub }) => {
    await openQuick(page);
    assert.deepEqual(await quick(page).locator('.setup-part').evaluateAll((all) => all.map((p) => p.dataset.part)), ['features']);
    assert.match(await quick(page).locator('.lead').textContent(), /Nothing is left to choose/);
    await quickFinish(page).click();
    await page.getByRole('heading', { name: 'Simmer is set up' }).waitFor();
    assert.ok(!('admin_password' in stub.finished.body));
  });
});

test('setup quick: an HTTPS proxy is one ticked line; ticked sends its address, unticked sends nothing about it', async () => {
  const REACH = ['server.public_origin', 'server.cookie_secure', 'server.trusted_proxies', 'server.require_https_login', 'server.allowed_hosts'];
  await withPage(withSetup({ proxy: true }), async ({ page, stub }) => {
    await openQuick(page);
    const box = quick(page).locator('input[name=quick-proxy]');
    assert.ok(await box.isChecked(), 'ticked from the start, and on the screen: never applied silently');
    assert.match(await quick(page).locator('.setup-proxy').textContent(), /This server is reached through https:\/\/\S+ \(an HTTPS proxy was detected\)/);
    assert.equal(await quick(page).locator('.banner', { hasText: 'plain HTTP' }).count(), 0);
    await fillQuickAdmin(page);
    await quickFinish(page).click();
    await page.getByRole('heading', { name: 'Simmer is set up' }).waitFor();
    const set = stub.finished.body.set;
    assert.match(set['server.public_origin'], /^https:\/\//);
    assert.equal(set['server.cookie_secure'], true);
    assert.ok(Array.isArray(set['server.trusted_proxies']) && set['server.trusted_proxies'].length > 0);
  });
  await withPage(withSetup({ proxy: true }), async ({ page, stub }) => {
    await openQuick(page);
    await quick(page).locator('input[name=quick-proxy]').uncheck();
    // the steps ask the same question, and have the same answer
    await page.getByRole('button', { name: 'More options' }).click();
    await step(page).waitFor();
    assert.ok(await step(page).locator('input[name=reach-proxy][value=no]').isChecked());
    await step(page).locator('input[name=reach-proxy][value=yes]').check();
    await page.getByRole('button', { name: 'Back to quick setup' }).click();
    assert.ok(await quick(page).locator('input[name=quick-proxy]').isChecked());
    await quick(page).locator('input[name=quick-proxy]').uncheck();
    await fillQuickAdmin(page);
    await quickFinish(page).click();
    await page.getByRole('heading', { name: 'Simmer is set up' }).waitFor();
    const sent = stub.finished.body;
    for (const k of REACH) assert.ok(!(k in sent.set) && !sent.unset.includes(k), `${k} is not sent`);
  });
});

test('setup quick: "More options" opens the steps with what was entered, and the way back keeps it too', () =>
  withPage(SETUP, async ({ page, stub }) => {
    await openQuick(page);
    await fillQuickAdmin(page);
    await quick(page).getByRole('radio', { name: 'PostgreSQL' }).check();
    await quick(page).locator('input[name="database.url"]').fill('postgres://simmer:secret-word@db.example.org/simmer');
    await quick(page).getByRole('radio', { name: 'On a git server' }).check();
    await quick(page).locator('input[name="storage.repo_url"]').fill('ssh://git@git.example.org/me/recipes.git');
    await page.getByRole('button', { name: 'More options' }).click();
    await step(page).waitFor();
    assert.equal(await quick(page).count(), 0);
    assert.equal(await stepId(page), 'reach');
    assert.match(await step(page).locator('.setup-count').textContent(), /Step 1 of 9/);
    assert.ok(await step(page).getByRole('heading', { level: 2 }).evaluate((h) => h === document.activeElement));
    await next(page); await next(page);
    assert.equal(await stepId(page), 'admin');
    assert.equal(await step(page).locator('input[name=admin-password]').inputValue(), PASSWORD);
    assert.equal(await step(page).locator('input[name=admin-password-again]').inputValue(), PASSWORD);
    await next(page);
    assert.ok(await step(page).getByRole('radio', { name: 'PostgreSQL' }).isChecked());
    assert.equal(await step(page).locator('input[name="database.url"]').inputValue(), 'postgres://simmer:secret-word@db.example.org/simmer');
    await next(page);
    assert.ok(await step(page).getByRole('radio', { name: 'On a git server' }).isChecked());
    assert.equal(await step(page).locator('input[name="storage.repo_url"]').inputValue(), 'ssh://git@git.example.org/me/recipes.git');
    // a choice made in the steps comes back to the quick screen and is sent from there
    await goTo(page, 'mcp');
    await page.getByRole('radio', { name: 'Read only' }).check();
    await page.getByRole('button', { name: 'Back to quick setup' }).click();
    await quick(page).waitFor();
    assert.equal(await step(page).count(), 0);
    assert.equal(await quick(page).locator('input[name=admin-password]').inputValue(), PASSWORD);
    assert.ok(await quick(page).getByRole('radio', { name: 'PostgreSQL' }).isChecked());
    await quickFinish(page).click();
    await page.getByRole('heading', { name: 'Simmer is set up' }).waitFor();
    const sent = stub.finished.body;
    assert.equal(sent.set['mcp.mode'], 'read-only');
    assert.equal(sent.secrets['database.url'], 'postgres://simmer:secret-word@db.example.org/simmer');
    assert.equal(sent.set['storage.repo_url'], 'ssh://git@git.example.org/me/recipes.git');
  }));

test('setup quick: finish refused: the reason stands at its field on the quick screen, or on the step that has it', async () => {
  // the store as a whole: the message is on the quick screen, with the focus, and Finish works again
  await withPage(withSetup({ finishFails: 'store' }, { allowHttp: [400, 422, 500, 502] }), async ({ page, stub }) => {
    await openQuick(page);
    await fillQuickAdmin(page);
    await quickFinish(page).click();
    const failed = quick(page).locator('.banner', { hasText: 'Setup could not be finished' });
    await failed.waitFor();
    assert.ok(await failed.evaluate((b) => b === document.activeElement || b.contains(document.activeElement)), 'the message has the focus');
    assert.equal(await quick(page).locator('input[name=admin-password]').inputValue(), PASSWORD, 'nothing typed is lost');
    stub.opts.setup.finishFails = null;
    await quickFinish(page).click();
    await page.getByRole('heading', { name: 'Simmer is set up' }).waitFor();
  });
  // a setting that is only in the steps: its step opens, with the message at the field
  await withPage({ ...SETUP, allowHttp: [503, 400, 422] }, async ({ page, stub }) => {
    await open(page);
    await step(page).locator('details > summary', { hasText: 'Set the address by hand' }).click();
    await step(page).locator('input[name="server.public_origin"]').fill('recipes.example.org');
    await page.getByRole('button', { name: 'Back to quick setup' }).click();
    await fillQuickAdmin(page);
    await quickFinish(page).click();
    await page.waitForFunction(() => { const s = document.querySelector('.setup-step:not([hidden])'); return s && s.dataset.step === 'reach'; });
    assert.match(await errorOf(step(page).locator('input[name="server.public_origin"]')), /must start with https:\/\/ or http:\/\//);
    assert.equal(stub.finished, undefined);
  });
});

for (const colorScheme of ['light', 'dark']) {
  test(`setup quick a11y (${colorScheme}): names, labels, contrast and focus, with everything open and with everything fixed`, async () => {
    const problems = [];
    await withPage(withSetup({ proxy: true }, { colorScheme }), async ({ page }) => {
      await openQuick(page);
      await quick(page).getByRole('radio', { name: 'PostgreSQL' }).check();
      await quick(page).getByRole('radio', { name: 'On a git server' }).check();
      await quick(page).getByRole('checkbox', { name: 'Use AI features' }).check();
      await quick(page).locator('details.cfg-ai-about > summary').click();
      await quickFinish(page).click();   // an error next to a field
      problems.push(...(await audit(page)).map((p) => `open: ${p}`));
      problems.push(...(await focusAudit(page)).map((p) => `open: ${p}`));
    });
    await withPage(withSetup(ALL_FIXED, { colorScheme }), async ({ page }) => {
      await openQuick(page);
      problems.push(...(await audit(page)).map((p) => `fixed: ${p}`));
    });
    assert.deepEqual(problems, []);
  });
}

test('setup quick: 400% zoom (320px): no sideways scrolling, with everything open', () =>
  withPage(withSetup({ proxy: true, fixed: { 'server.allowed_hosts': { value: ['a-very-long-host-name.recipes.example.org'], variable: 'SIMMER_ALLOWED_HOSTS' } } }, { viewport: { width: 320, height: 640 } }), async ({ page }) => {
    await openQuick(page);
    await quick(page).getByRole('radio', { name: 'PostgreSQL' }).check();
    await quick(page).getByRole('radio', { name: 'On a git server' }).check();
    await quick(page).getByRole('checkbox', { name: 'Use AI features' }).check();
    await quick(page).locator('details.cfg-ai-about > summary').click();
    const sw = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    assert.equal(sw, 0, `scrolls sideways by ${sw}px`);
  }));

// ---- the steps ----------------------------------------------------------------------------------

test('setup: the steps are a menu on the left; any step opens at once, and Finish still checks them all', () =>
  withPage({ ...SETUP, viewport: { width: 1280, height: 900 } }, async ({ page }) => {
    await open(page);
    const menu = page.getByRole('navigation', { name: 'Steps' });
    const links = menu.locator('.setup-step-link');
    assert.equal(await links.count(), 9);
    assert.deepEqual(await menu.locator('.setup-step-n').allTextContents(), ['1', '2', '3', '4', '5', '6', '7', '8', '9']);
    assert.equal(await links.evaluateAll((all) => all.filter((b) => b.disabled).length), 0, 'no step is locked');
    // the menu stands left of the step, its items one under the other
    const m = await menu.boundingBox(), st = await step(page).boundingBox();
    assert.ok(m.x + m.width <= st.x, 'the menu is left of the step');
    const ys = await links.evaluateAll((all) => all.map((b) => Math.round(b.getBoundingClientRect().top)));
    assert.deepEqual(ys, [...ys].sort((x, y) => x - y)); assert.equal(new Set(ys).size, 9);
    if (process.env.SHOT) await page.screenshot({ path: process.env.SHOT, fullPage: true });
    // straight to a later step, without Continue
    await menu.getByRole('button', { name: 'AI features' }).click();
    assert.equal(await stepId(page), 'ai');
    assert.equal(await menu.locator('[aria-current=step]').textContent(), '6AI features');
    assert.ok(await step(page).getByRole('heading', { level: 2 }).evaluate((h) => h === document.activeElement));
    // and to the last one: Finish finds the password that was never given and opens its step
    await menu.getByRole('button', { name: 'Check and finish' }).click();
    assert.equal(await stepId(page), 'summary');
    await step(page).getByRole('button', { name: 'Finish setup' }).click();
    assert.equal(await stepId(page), 'admin');
    assert.match(await errorOf(step(page).locator('input[name=admin-password]')), /Enter a password/);
    // the way back to the quick screen is in the menu
    await menu.getByRole('button', { name: 'Back to quick setup' }).click();
    await quick(page).waitFor();
  }));

test('setup: on a phone the menu is the open step alone, above it', () =>
  withPage({ ...SETUP, viewport: { width: 390, height: 800 } }, async ({ page }) => {
    await open(page);
    const menu = page.getByRole('navigation', { name: 'Steps' });
    assert.equal(await menu.locator('.setup-step-link:visible').count(), 1);
    const m = await menu.boundingBox(), st = await step(page).boundingBox();
    assert.ok(m.y + m.height <= st.y, 'the menu is above the step');
  }));

test('setup: the steps come in order, each with a heading that takes the focus; Back keeps what was typed', () =>
  withPage(SETUP, async ({ page }) => {
    await open(page);
    const seen = [];
    for (let i = 0; i < 9; i++) {
      const id = await stepId(page);
      seen.push(id);
      assert.match(await step(page).locator('.setup-count').textContent(), new RegExp(`Step ${i + 1} of 9`));
      assert.ok(await step(page).getByRole('heading', { level: 2 }).evaluate((h) => h === document.activeElement), `the heading of ${id} has the focus`);
      assert.equal(await page.locator('.setup-step-link[aria-current=step]').count(), 1);
      if (id === 'admin') await fillAdmin(page);
      if (id !== 'summary') await next(page);
    }
    assert.deepEqual(seen, ['reach', 'access', 'admin', 'database', 'store', 'ai', 'mcp', 'ldap', 'summary']);
    // on plain HTTP the first step and the summary say that passwords travel unencrypted
    assert.match(await step(page).textContent(), /passwords travel unencrypted/);
    await step(page).getByRole('button', { name: 'Change: The administrator\'s password' }).click();
    assert.equal(await stepId(page), 'admin');
    assert.equal(await step(page).locator('input[name=admin-password]').inputValue(), PASSWORD);
    await step(page).getByRole('button', { name: 'Back' }).click();
    assert.equal(await stepId(page), 'access');
  }));

test('setup: the first step warns plainly on plain HTTP, and takes the address of an HTTPS proxy as its suggestion', async () => {
  await withPage(SETUP, async ({ page }) => {
    await open(page);
    const warn = step(page).locator('.banner', { hasText: 'This page is on plain HTTP' });
    assert.match(await warn.textContent(), /passwords typed here travel unencrypted/);
  });
  await withPage(withSetup({ proxy: true }), async ({ page, stub }) => {
    await open(page);
    assert.equal(await step(page).locator('.banner', { hasText: 'plain HTTP' }).count(), 0);
    assert.ok(await step(page).locator('input[name=reach-proxy][value=yes]').isChecked());
    await goTo(page, 'summary');
    await step(page).getByRole('button', { name: 'Finish setup' }).click();
    await page.getByRole('heading', { name: 'Simmer is set up' }).waitFor();
    const set = stub.finished.body.set;
    assert.match(set['server.public_origin'], /^https:\/\//);
    assert.ok(Array.isArray(set['server.trusted_proxies']) && set['server.trusted_proxies'].length > 0);
  });
});

test('setup: each preset fills the table of who may do what; a line can then be changed by itself', () =>
  withPage(SETUP, async ({ page, stub }) => {
    await open(page);
    await goTo(page, 'access');
    const user = { 'access.add': 'user', 'access.modify': 'user', 'access.remove': 'user', 'access.note': 'user', 'access.ai': 'user', 'access.shopping_read': 'user', 'access.shopping_write': 'user', 'access.meal_plan_read': 'user', 'access.meal_plan_write': 'user' };
    assert.ok(await page.locator('input[name=access-preset][value=shared]').isChecked(), 'Shared is the choice to begin with');
    assert.deepEqual(await levels(page), user);
    assert.equal(await page.locator('tr[data-setting="access.read"] td').textContent(), 'Anyone');

    await page.getByRole('radio', { name: 'Open (kiosk)' }).check();
    assert.deepEqual(await levels(page), { 'access.add': 'off', 'access.modify': 'off', 'access.remove': 'off', 'access.note': 'off', 'access.ai': 'user', 'access.shopping_read': 'off', 'access.shopping_write': 'off', 'access.meal_plan_read': 'off', 'access.meal_plan_write': 'off' });
    assert.equal(await page.locator('tr[data-setting="access.read"] td').textContent(), 'Anyone');

    await page.getByRole('radio', { name: 'Private' }).check();
    assert.deepEqual(await levels(page), user);
    assert.equal(await page.locator('tr[data-setting="access.read"] td').textContent(), 'People who are logged in');

    await page.getByRole('radio', { name: 'Shared' }).check();
    assert.deepEqual(await levels(page), user);
    assert.equal(await page.locator('tr[data-setting="access.read"] td').textContent(), 'Anyone');

    // the table is the choice: one line changed after the preset filled it
    await page.getByRole('radio', { name: 'Open (kiosk)' }).check();
    await page.getByRole('combobox', { name: 'Add notes to recipes' }).selectOption('anyone');
    assert.ok(await page.locator('input[name=access-preset][value=kiosk]').isChecked(), 'the preset stays chosen');
    await goTo(page, 'summary');
    assert.match(await step(page).locator('.setup-summary-row[data-step=access]').textContent(), /Add notes to recipes: Anyone/);
    await step(page).getByRole('button', { name: 'Finish setup' }).click();
    await page.getByRole('heading', { name: 'Simmer is set up' }).waitFor();
    const set = stub.finished.body.set;
    assert.equal(set['access.preset'], 'kiosk');
    assert.deepEqual([set['access.add'], set['access.modify'], set['access.remove'], set['access.note'], set['access.ai']], ['off', 'off', 'off', 'anyone', 'user']);
    assert.equal(stub.levels().note, 'anyone');
  }));

test('setup: the administrator\'s password is asked twice and must be long enough', () =>
  withPage(SETUP, async ({ page }) => {
    await open(page);
    await goTo(page, 'admin');
    const first = step(page).locator('input[name=admin-password]');
    const again = step(page).locator('input[name=admin-password-again]');
    assert.match(await step(page).textContent(), /At least 8 characters/);
    await next(page);
    assert.match(await errorOf(first), /Enter a password/);
    await fillAdmin(page, 'short');
    await next(page);
    assert.match(await errorOf(first), /at least 8 characters/);
    await fillAdmin(page, PASSWORD, PASSWORD + 'x');
    await next(page);
    assert.match(await errorOf(again), /not the same/);
    assert.equal(await stepId(page), 'admin');
    await fillAdmin(page);
    await next(page);
    assert.equal(await stepId(page), 'database');
  }));

test('setup: a setting the environment gives is shown with its value and cannot be changed; a secret is never shown', () =>
  withPage(withSetup({ fixed: { 'mcp.mode': { value: 'read-only', variable: 'SIMMER_MCP_MODE' }, 'ai.api_key': { value: 'sk-never-shown', variable: 'SIMMER_LLM_API_KEY' }, 'ai.base_url': { value: 'http://ai.example.org:8080/v1', variable: 'SIMMER_LLM_BASE_URL' } } }), async ({ page, stub }) => {
    await open(page);
    await goTo(page, 'ai');
    const url = step(page).locator('[data-setting="ai.base_url"]');
    assert.equal(await url.getAttribute('data-fixed'), 'true');
    assert.match(await url.textContent(), /http:\/\/ai\.example\.org:8080\/v1/);
    assert.match(await url.textContent(), /Set by the environment \(SIMMER_LLM_BASE_URL\)\. It cannot be changed here\./);
    assert.equal(await step(page).locator('input[name="ai.base_url"]').count(), 0);
    const key = step(page).locator('[data-setting="ai.api_key"]');
    assert.match(await key.textContent(), /Set by the environment \(SIMMER_LLM_API_KEY\)/);
    assert.equal(await key.locator(".cfg-fixed-value").textContent(), "Set");
    assert.ok(!(await page.content()).includes('sk-never-shown'), 'the value of a secret is nowhere on the page');
    // an endpoint the environment gives switches the AI on, so the step asks for a model
    assert.ok(await step(page).locator('input[name="ai.enabled"]').isChecked());
    await next(page);
    assert.equal(await stepId(page), 'ai');
    await step(page).locator('input[name="ai.model"]').fill('my-model');
    await goTo(page, 'mcp');
    const mode = step(page).locator('[data-setting="mcp.mode"]');
    assert.match(await mode.textContent(), /Read only/);
    assert.match(await mode.textContent(), /Set by the environment \(SIMMER_MCP_MODE\)/);
    assert.equal(await step(page).locator('input[name=mcp-mode]').count(), 0);
    await goTo(page, 'summary');
    await step(page).getByRole('button', { name: 'Finish setup' }).click();
    await page.getByRole('heading', { name: 'Simmer is set up' }).waitFor();
    const sent = stub.finished.body;
    for (const k of ['mcp.mode', 'ai.api_key', 'ai.base_url']) assert.ok(!(k in sent.set) && !(k in sent.secrets) && !sent.unset.includes(k), `${k} is not sent`);
  }));

// ---- the Test buttons ---------------------------------------------------------------------------

test('setup: Test the database: SQLite passes; a PostgreSQL address is needed, tested, and a failure says why', () =>
  withPage(SETUP, async ({ page, stub }) => {
    await open(page);
    await goTo(page, 'database');
    await step(page).getByRole('button', { name: 'Test the database' }).click();
    await testResult(page).locator('.banner', { hasText: 'The test passed' }).waitFor();
    assert.deepEqual((await waitForRequests(stub, 'POST', '/api/setup/test/database'))[0].body, { kind: 'sqlite' });

    await page.getByRole('radio', { name: 'PostgreSQL' }).check();
    const url = step(page).locator('input[name="database.url"]');
    await url.fill('postgres://simmer:pw@unreachable.example.org/simmer');
    await step(page).getByRole('button', { name: 'Test the database' }).click();
    const failed = testResult(page).locator('.banner', { hasText: 'The test failed' });
    await failed.waitFor();
    assert.ok((await testResult(page).locator('.cfg-checks li').count()) > 0);
    assert.match(await testResult(page).locator('.cfg-checks li').first().textContent(), /^Failed: /);

    await url.fill('postgres://simmer:pw@db.example.org/simmer');
    await step(page).getByRole('button', { name: 'Test the database' }).click();
    await testResult(page).locator('.banner', { hasText: 'The test passed' }).waitFor();
    assert.match(await testResult(page).locator('.cfg-checks li').first().textContent(), /^Passed: /);
    const last = stub.requests('POST', '/api/setup/test/database').pop();
    assert.equal(last.body.url, 'postgres://simmer:pw@db.example.org/simmer');
    assert.equal(last.headers['x-setup-code'].replace(/[\s-]/g, ''), SETUP_CODE.replace(/-/g, ''));

    // an address is needed before the step can be left
    await url.fill('');
    await next(page);
    assert.equal(await stepId(page), 'database');
    assert.ok((await errorOf(url)).length > 0);
  }));

test('setup: Test the recipe store, the AI endpoint and the directory: a pass and a failure each', () =>
  withPage(SETUP, async ({ page, stub }) => {
    await open(page);
    await goTo(page, 'store');
    const pass = () => testResult(page).locator('.banner', { hasText: 'The test passed' });
    const fail = () => testResult(page).locator('.banner', { hasText: 'The test failed' });
    await step(page).getByRole('button', { name: 'Test the recipe store' }).click();
    await pass().waitFor();
    await page.getByRole('radio', { name: 'On a git server' }).check();
    await step(page).locator('input[name="storage.repo_url"]').fill('ssh://git@unreachable.example.org/cook/recipes.git');
    await step(page).getByRole('button', { name: 'Test the recipe store' }).click();
    await fail().waitFor();
    await step(page).locator('input[name="storage.repo_url"]').fill('ssh://git@git.example.org/cook/recipes.git');
    await step(page).locator('input[name="storage.ssh_key"]').fill('/data/ssh/id_ed25519');
    await step(page).getByRole('button', { name: 'Test the recipe store' }).click();
    await pass().waitFor();
    assert.deepEqual(await testResult(page).locator('.cfg-checks li').evaluateAll((all) => all.map((li) => li.dataset.check)), ['ssh_key', 'reach', 'branch', 'push']);
    assert.equal(stub.requests('POST', '/api/setup/test/store').pop().body.ssh_key, '/data/ssh/id_ed25519');

    await goTo(page, 'ai');
    assert.equal(await step(page).locator('input[name="ai.enabled"]').isChecked(), false, 'AI is off to begin with');
    await step(page).locator('input[name="ai.enabled"]').check();
    await step(page).locator('input[name="ai.base_url"]').fill('http://unreachable.example.org/v1');
    await step(page).locator('input[name="ai.model"]').fill('my-model');
    await step(page).getByRole('button', { name: 'Test Model', exact: true }).click();
    await fail().waitFor();
    await step(page).locator('input[name="ai.base_url"]').fill('http://ai.example.org:8080/v1');
    await step(page).locator('input[name="ai.api_key"]').fill('sk-typed-here');
    await step(page).getByRole('button', { name: 'Test Model', exact: true }).click();
    await pass().waitFor();
    assert.equal(stub.requests('POST', '/api/setup/test/ai').pop().body.api_key, 'sk-typed-here');
    // a model is needed when the AI is on
    await step(page).locator('input[name="ai.model"]').fill('');
    await next(page);
    assert.equal(await stepId(page), 'ai');
    assert.ok((await errorOf(step(page).locator('input[name="ai.model"]'))).length > 0);
    await step(page).locator('input[name="ai.enabled"]').uncheck();
    await goTo(page, 'ldap');

    await step(page).locator('details.cfg-advanced > summary').click();
    await step(page).locator('input[name="auth.ldap.url"]').fill('ldap://ldap.example.org:389');
    await step(page).locator('input[name="auth.ldap.name_pattern"]').fill('uid={name},ou=people,dc=example,dc=org');
    await step(page).locator('input[name=ldap-test-name]').fill('alice');
    await step(page).locator('input[name=ldap-test-password]').fill('wrong');
    await step(page).getByRole('button', { name: 'Test the directory' }).click();
    await fail().waitFor();
    await step(page).locator('input[name=ldap-test-password]').fill('pw');
    await step(page).getByRole('button', { name: 'Test the directory' }).click();
    await pass().waitFor();
    assert.match(await testResult(page).textContent(), /uid=alice,ou=people,dc=example,dc=org/);
  }));

// ---- finishing ----------------------------------------------------------------------------------

test('setup: finish refused: the server\'s message stands next to the setting it names, and nothing typed is lost', () =>
  withPage({ ...SETUP, allowHttp: [503, 400, 422] }, async ({ page, stub }) => {
    await open(page);
    await goTo(page, 'reach');
    await step(page).locator('details > summary', { hasText: 'Set the address by hand' }).click();
    await step(page).locator('input[name="server.public_origin"]').fill('recipes.example.org');
    await goTo(page, 'summary');
    await step(page).getByRole('button', { name: 'Finish setup' }).click();
    // 422 invalid_settings names the setting by its key, in `setting`: shown at that field
    await page.waitForFunction(() => document.querySelector('.setup-step:not([hidden])').dataset.step === 'reach');
    const origin = step(page).locator('input[name="server.public_origin"]');
    assert.equal(stub.requests('POST', '/api/setup/finish').length, 1);
    assert.match(await errorOf(origin), /server\.public_origin "recipes\.example\.org" must start with https:\/\/ or http:\/\//);
    assert.doesNotMatch(await errorOf(origin), /PUBLIC_ORIGIN/);
    assert.equal(await origin.inputValue(), 'recipes.example.org');
    assert.equal(stub.finished, undefined);
    assert.ok(stub.opts.setup, 'the server is still in setup');

    // two settings that do not fit together come in `settings`: shown at the first of them
    await origin.fill('http://recipes.example.org');
    await step(page).locator('input[name="server.cookie_secure"]').check();
    await goTo(page, 'summary');
    await step(page).getByRole('button', { name: 'Finish setup' }).click();
    await page.waitForFunction(() => document.querySelector('.setup-step:not([hidden])').dataset.step === 'reach');
    const cookie = step(page).locator('input[name="server.cookie_secure"]');
    assert.match(await errorOf(cookie), /server\.cookie_secure = true needs server\.public_origin/);
    assert.equal(stub.finished, undefined);
  }));

test('setup: finish refused for the database or the store: the message is on the last step; finishing again succeeds', () =>
  withPage(withSetup({ finishFails: 'database' }, { allowHttp: [400, 422, 500, 502] }), async ({ page, stub }) => {
    await open(page);
    await goTo(page, 'mcp');
    await page.getByRole('radio', { name: 'Read only' }).check();
    await goTo(page, 'summary');
    const finish = step(page).getByRole('button', { name: 'Finish setup' });
    await finish.click();
    const failed = step(page).locator('.banner', { hasText: 'Setup could not be finished' });
    await failed.waitFor();
    assert.ok((await failed.textContent()).length > 'Setup could not be finished'.length + 20, 'the server\'s reason is shown');
    // a plain sentence first, then what the database said, as the server passes it on in `detail`
    assert.match(await failed.textContent(), /the database cannot be opened: .*Nothing was saved; correct the settings and try again\. The details: \S/i);
    assert.ok(await failed.evaluate((b) => b === document.activeElement || b.contains(document.activeElement)), 'the message has the focus');
    assert.equal(await stepId(page), 'summary');
    assert.ok(await finish.isEnabled());

    stub.opts.setup.finishFails = null;
    await finish.click();
    await page.getByRole('heading', { name: 'Simmer is set up' }).waitFor();
    const done = page.locator('.setup-done');
    assert.match(await done.locator('[data-report=admin]').textContent(), /Log in as admin with the password you chose/);
    assert.match(await done.locator('[data-report=access]').textContent(), /shared/i);
    assert.match(await done.locator('[data-report=mcp]').textContent(), /token/i);
    assert.match(await done.textContent(), /Notes from the server/);
    assert.equal(await done.locator('.banner', { hasText: 'Restart the server' }).count(), 0);
    assert.equal(stub.finished.body.admin_password, PASSWORD);
    assert.equal(stub.finished.body.set['mcp.mode'], 'read-only');
    assert.ok(!(await page.content()).includes(PASSWORD), 'the password is not left on the page');

    await done.getByRole('button', { name: 'Open Simmer' }).click();
    await page.waitForFunction(() => document.documentElement.dataset.chrome !== 'setup' && document.documentElement.dataset.ready === 'true');
    assert.ok(await page.locator('.topbar').isVisible());
    // the administrator can log in with the password that was chosen
    const r = await page.context().request.post('/api/login', { data: { uid: 'admin', password: PASSWORD } });
    assert.equal(r.status(), 200);
    assert.equal((await r.json()).admin, true);
  }));

test('setup: finished with a setting that waits for a restart: the last screen says to restart', () =>
  withPage(withSetup({ restartPending: ['server.bind'] }), async ({ page }) => {
    await open(page);
    await goTo(page, 'summary');
    await step(page).getByRole('button', { name: 'Finish setup' }).click();
    await page.getByRole('heading', { name: 'Simmer is set up' }).waitFor();
    const restart = page.locator('.setup-done .banner', { hasText: 'Restart the server to finish' });
    assert.match(await restart.textContent(), /server\.bind/);
    assert.equal(await page.locator('.setup-done [data-report=mcp]').count(), 0, 'no token was made: MCP is off');
  }));

test('setup: a page that is open when the server goes back to setup shows the setup screen', () =>
  withPage({ login: 'alice', allowHttp: [503] }, async ({ page, stub }) => {
    stub.opts.setup = {};
    await page.evaluate(() => { location.hash = '#/library'; });
    await page.getByRole('heading', { name: 'Set up Simmer' }).waitFor();
    assert.equal(await page.locator('html').getAttribute('data-chrome'), 'setup');
  }));

// ---- accessibility ------------------------------------------------------------------------------

for (const colorScheme of ['light', 'dark']) {
  test(`setup a11y (${colorScheme}): names, labels, contrast and focus on the code screen, every step and the last screen`, () =>
    withPage({ ...SETUP, colorScheme, allowHttp: [503, 401] }, async ({ page }) => {
      const problems = [];
      const check = async (where, opts = {}) => problems.push(...(await audit(page, opts)).map((p) => `${where}: ${p}`));
      await enterCode(page, 'AAAA-BBBB-CCCC-DDDD');
      await page.waitForFunction(() => document.querySelector('input[name=setup-code]').getAttribute('aria-invalid') === 'true');
      await check('code');
      await open(page);
      for (let i = 0; i < 9; i++) {
        const id = await stepId(page);
        if (id === 'database') await page.getByRole('radio', { name: 'PostgreSQL' }).check();
        if (id === 'store') await page.getByRole('radio', { name: 'On a git server' }).check();
        if (id === 'ai') await step(page).locator('input[name="ai.enabled"]').check();
        if (id === 'ldap') await step(page).locator('details.cfg-advanced > summary').click();
        await check(id);
        if (id === 'access') problems.push(...(await focusAudit(page)).map((p) => `${id}: ${p}`));
        if (id === 'database') await page.getByRole('radio', { name: 'SQLite (recommended)' }).check();
        if (id === 'store') await page.getByRole('radio', { name: 'On this server (recommended)' }).check();
        if (id === 'ai') await step(page).locator('input[name="ai.enabled"]').uncheck();
        if (id === 'admin') await fillAdmin(page);
        if (id !== 'summary') await next(page);
      }
      await step(page).getByRole('button', { name: 'Finish setup' }).click();
      await page.getByRole('heading', { name: 'Simmer is set up' }).waitFor();
      await check('done');
      assert.deepEqual(problems, []);
    }));
}

test('setup: the whole way with the keyboard only', () =>
  withPage(SETUP, async ({ page, stub }) => {
    await page.keyboard.type(SETUP_CODE);
    await page.keyboard.press('Enter');
    await quick(page).waitFor();
    const press = async (name, within = '.setup-step:not([hidden])') => {
      for (let i = 0; i < 80; i++) {
        await page.keyboard.press('Tab');
        const hit = await page.evaluate(([n, w]) => { const a = document.activeElement; return a && a.tagName === 'BUTTON' && a.textContent.trim() === n && !!a.closest(w); }, [name, within]);
        if (hit) { await page.keyboard.press('Enter'); return; }
      }
      throw new Error('Tab never reached the button ' + name);
    };
    await press('More options', '.setup-quick-card');
    await step(page).waitFor();
    for (let i = 0; i < 8; i++) {
      if ((await stepId(page)) === 'admin') {
        await page.keyboard.press('Tab'); await page.keyboard.type(PASSWORD);
        await page.keyboard.press('Tab'); await page.keyboard.press('Tab'); await page.keyboard.type(PASSWORD);
        assert.equal(await step(page).locator('input[name=admin-password-again]').inputValue(), PASSWORD);
      }
      if ((await stepId(page)) === 'access') {
        // the presets are one stop: the arrow keys move between them
        await page.keyboard.press('Tab');
        await page.keyboard.press('ArrowDown');
        assert.ok(await page.locator('input[name=access-preset][value=private]').isChecked());
      }
      await press('Continue');
    }
    assert.equal(await stepId(page), 'summary');
    await press('Finish setup');
    await page.getByRole('heading', { name: 'Simmer is set up' }).waitFor();
    assert.equal(stub.finished.body.set['access.preset'], 'private');
    assert.ok(await page.getByRole('heading', { name: 'Simmer is set up' }).evaluate((h) => h === document.activeElement || h.contains(document.activeElement) || document.activeElement.closest('.setup-done') !== null));
  }));

const TEXT_SPACING = '*,*::before,*::after{line-height:1.5!important;letter-spacing:.12em!important;word-spacing:.16em!important}p{margin-bottom:2em!important}';
test('setup: 400% zoom (320px): no sideways scrolling on the code screen, on any step or on the last screen', () =>
  withPage({ ...SETUP, viewport: { width: 320, height: 640 }, context: { bypassCSP: true } }, async ({ page }) => {
    const problems = [];
    const check = async (where) => {
      for (const spacing of [false, true]) {
        const tag = spacing ? await page.addStyleTag({ content: TEXT_SPACING }) : null;
        const sw = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
        if (sw > 0) problems.push(`${where}${spacing ? ' (spacing)' : ''}: scrolls sideways by ${sw}px`);
        if (tag) await tag.evaluate((n) => n.remove());
      }
    };
    await check('code');
    await open(page);
    for (let i = 0; i < 9; i++) {
      const id = await stepId(page);
      if (id === 'database') await page.getByRole('radio', { name: 'PostgreSQL' }).check();
      if (id === 'store') await page.getByRole('radio', { name: 'On a git server' }).check();
      if (id === 'ai') await step(page).locator('input[name="ai.enabled"]').check();
      await check(id);
      if (id === 'database') await page.getByRole('radio', { name: 'SQLite (recommended)' }).check();
      if (id === 'store') await page.getByRole('radio', { name: 'On this server (recommended)' }).check();
      if (id === 'ai') await step(page).locator('input[name="ai.enabled"]').uncheck();
      if (id === 'admin') await fillAdmin(page);
      if (id !== 'summary') await next(page);
    }
    await step(page).getByRole('button', { name: 'Finish setup' }).click();
    await page.getByRole('heading', { name: 'Simmer is set up' }).waitFor();
    await check('done');
    assert.deepEqual(problems, []);
  }));
