'use strict';
// The server's settings on the settings page (views/settings/server.js, docs/SETUP_API.md
// section 7): each section is a page of Settings (#/settings/<id>); they load from one
// GET /api/settings, save with PUT /api/settings, show where a
// value comes from, a setting fixed by the environment, a value that waits for a restart, and
// what the server refuses (a value that is not valid, a change that would lock everybody out).
// The shell (the menu, the addresses, leaving a section with edits), People and "Change password"
// are in settings.test.cjs, Backup in backup.test.cjs.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { audit } = require('./lib/a11y.cjs');
after(closeBrowser);

const ACCOUNTS = [{ name: 'admin', password: 'adminpass', role: 'admin' }, { name: 'Uma', password: 'umapass12', role: 'user' }];
const AS_ADMIN = { login: 'admin', hash: '#/settings', stub: { accounts: ACCOUNTS } };
const asAdmin = (stub = {}, more = {}) => ({ ...AS_ADMIN, ...more, stub: { accounts: ACCOUNTS, ...stub } });
// the server's sections: the id in the address and the heading
const TITLES = { access: 'Who may do what', login: 'Logging in', ai: 'AI features', mcp: 'AI assistants (MCP)', shopping: 'Shopping lists', 'meal-plan': 'Meal plan', reach: 'How this server is reached', storage: 'Database and recipe store', other: 'Other settings' };
const MENU = ['People', 'Who may do what', 'Logging in', 'AI features', 'AI assistants', 'Shopping lists', 'Meal plan', 'Reaching it', 'Database & store', 'Backup', 'Recently deleted', 'Video import tools', 'Logs', 'Other settings'];

const region = (page, name) => page.getByRole('region', { name, exact: true });
const save = (r) => r.getByRole('button', { name: 'Save', exact: true });
const errorOf = (loc) => loc.evaluate((t) => (t.getAttribute('aria-describedby') || '').split(' ').filter(Boolean).map((id) => document.getElementById(id)).filter((n) => n && n.classList.contains('field-error') && !n.hidden).map((n) => n.textContent).join(' '));
const sourceOf = (r, key) => r.locator(`[data-setting="${key}"] .cfg-source`).textContent();
/**
 * Open a section by its address and wait until it is filled. With `discard` a section that is
 * left with edits asks first, and the answer is "Leave".
 */
async function open(page, id, { discard = false } = {}) {
  await page.evaluate((h) => { if (location.hash !== h) location.hash = h; }, '#/settings/' + id);
  if (discard) await page.getByRole('dialog', { name: 'Leave without saving?' }).getByRole('button', { name: 'Leave' }).click();
  const r = region(page, TITLES[id]);
  await r.locator(id === 'other' ? '.cfg-other' : id === 'storage' ? '.cfg-locked' : '.cfg-form').first().waitFor({ state: 'attached' });
  return r;
}
const puts = (stub) => stub.requests('PUT', '/api/settings');

// ---- loading ------------------------------------------------------------------------------------

test('server settings: an administrator has a section for each group, all filled from one GET /api/settings', () =>
  withPage(AS_ADMIN, async ({ page, stub }) => {
    assert.deepEqual(await page.getByRole('navigation', { name: 'Settings sections' }).getByRole('link').allTextContents(), MENU);
    const access = await open(page, 'access');
    assert.ok(await access.locator('input[name=access-preset][value=shared]').isChecked());
    assert.equal(await access.getByRole('combobox', { name: 'Add recipes' }).inputValue(), 'user');
    assert.ok(await (await open(page, 'mcp')).locator('input[name=mcp-mode][value=read-write]').isChecked());
    for (const id of ['login', 'reach', 'storage', 'other']) await open(page, id);
    // where a value comes from
    const ai = await open(page, 'ai');
    assert.equal(stub.requests('GET', '/api/settings').length, 1, 'the settings were asked for once, for all sections');
    assert.equal(await ai.locator('input[name="ai.base_url"]').inputValue(), 'http://ai.example.org:8080/v1');
    assert.equal(await sourceOf(ai, 'ai.base_url'), 'Saved in the config file.');
    assert.equal(await sourceOf(ai, 'ai.vision_model'), 'Not saved: the default applies.');
    // a secret is "saved" or "not saved", never a value
    assert.match(await ai.locator('[data-setting="ai.api_key"]').textContent(), /Nothing is saved yet\./);
    assert.equal(await ai.locator('input[name="ai.api_key"]').getAttribute('placeholder'), null, 'no key saved: the field is plainly empty');
    assert.equal(await ai.locator('input[name="ai.api_key"]').inputValue(), '');
  }));

test('server settings: the database and the recipe store are shown, can be tested, and cannot be changed here', () =>
  withPage(AS_ADMIN, async ({ page, stub }) => {
    const st = await open(page, 'storage');
    assert.equal(await st.locator('input:not([type=hidden]), select, textarea').count(), 0, 'nothing to type into');
    assert.equal(await st.getByRole('button', { name: 'Save' }).count(), 0);
    assert.match(await st.locator('[data-setting="storage.repo_branch"]').textContent(), /main/);
    assert.match(await st.locator('[data-setting="storage.repo_branch"]').textContent(), /Chosen at setup\. It cannot be changed here\./);
    assert.match(await st.locator('.cfg-how-to-change').textContent(), /export a backup, stop the server, change the config file .*import the backup.*docs\/SETUP_API\.md/);
    await st.getByRole('button', { name: 'Test the database' }).click();
    await st.locator('.cfg-test-result .banner', { hasText: 'The test passed' }).waitFor();
    await st.getByRole('button', { name: 'Test the recipe store' }).click();
    await st.locator('.cfg-test-result .banner', { hasText: 'The test passed' }).nth(1).waitFor();
    // the saved settings are tested: nothing is sent
    assert.deepEqual((await waitForRequests(stub, 'POST', '/api/settings/test/database'))[0].body, {});
    assert.deepEqual((await waitForRequests(stub, 'POST', '/api/settings/test/store'))[0].body, {});
  }));

test('server settings: a setting the environment gives is shown as fixed with the name of the variable', () =>
  withPage(asAdmin({ settings: { file: { 'mcp.mode': 'read-only' }, fixed: { 'mcp.mode': { value: 'read-write', variable: 'SIMMER_MCP_MODE' }, 'ai.api_key': { value: 'sk-never-shown', variable: 'SIMMER_LLM_API_KEY' } } } }), async ({ page }) => {
    const mode = (await open(page, 'mcp')).locator('[data-setting="mcp.mode"]');
    assert.equal(await mode.getAttribute('data-fixed'), 'true');
    assert.equal(await mode.locator('.cfg-fixed-value').textContent(), 'Read and write');
    assert.match(await mode.textContent(), /Set by the environment \(SIMMER_MCP_MODE\)\. It cannot be changed here\./);
    assert.equal(await region(page, 'AI assistants (MCP)').locator('input[name=mcp-mode]').count(), 0);
    const key = (await open(page, 'ai')).locator('[data-setting="ai.api_key"]');
    assert.equal(await key.locator('.cfg-fixed-value').textContent(), 'Set');
    assert.ok(!(await page.content()).includes('sk-never-shown'));
  }));

test('server settings: values that wait for a restart are marked "applies after a restart"', async () => {
  await withPage(asAdmin({ settings: { file: {}, restartPending: ['server.bind'] } }), async ({ page }) => {
    const other = await open(page, 'other');
    const note = other.locator('.banner', { hasText: 'Restart the server to apply these' });
    assert.match(await note.textContent(), /server\.bind/);
    await other.locator('details > summary').click();
    assert.match(await other.locator('tr[data-setting="server.bind"]').textContent(), /applies after a restart/);
    assert.equal(await other.locator('tr[data-pending=true]').count(), 1);
  });
  await withPage(AS_ADMIN, async ({ page }) => {
    const other = await open(page, 'other');
    assert.equal(await other.locator('.banner').count(), 0);
    assert.match(await other.textContent(), /Nothing is waiting for a restart\./);
  });
});

// ---- saving -------------------------------------------------------------------------------------

test('server settings: Save sends only what changed, says what was saved, and the page follows the new rules at once', () =>
  withPage(AS_ADMIN, async ({ page, stub }) => {
    const access = await open(page, 'access');
    await save(access).click();
    await access.locator('.banner', { hasText: 'Nothing was changed' }).waitFor();
    assert.equal(puts(stub).length, 0);

    const me = stub.requests('GET', '/api/me').length;
    await access.getByRole('combobox', { name: 'Add recipes' }).selectOption('admin');
    await save(access).click();
    const saved = access.locator('.cfg-saved');
    await saved.waitFor();
    assert.match(await saved.textContent(), /^Saved: /);
    assert.match(await saved.textContent(), /The change applies now, for everyone\./);
    assert.ok(await saved.evaluate((b) => b === document.activeElement), 'the report has the focus');
    const sent = puts(stub)[0].body;
    assert.deepEqual(sent.set, { 'access.add': 'admin' });
    assert.deepEqual([sent.unset || [], sent.secrets || {}], [[], {}]);
    assert.ok(puts(stub)[0].headers['x-csrf-token']);
    // GET /api/me was asked again, and the section shows the saved value and where it comes from
    assert.equal(stub.requests('GET', '/api/me').length, me + 1);
    assert.equal(await access.getByRole('combobox', { name: 'Add recipes' }).inputValue(), 'admin');
    assert.equal(stub.levels().add, 'admin');
    assert.equal(stub.requests('GET', '/api/settings').length, 1, 'the answer of the save is the new state');
  }));

test('server settings: switching MCP off and on: the menu follows, and a token that was made is announced', () =>
  withPage(asAdmin({ mcpMode: 'off', mcpToken: null }), async ({ page, stub }) => {
    const mcp = await open(page, 'mcp');
    assert.ok(await mcp.locator('input[name=mcp-mode][value=off]').isChecked());
    await mcp.getByRole('radio', { name: 'Read only' }).check();
    await save(mcp).click();
    await mcp.locator('.cfg-saved').waitFor();
    assert.deepEqual(puts(stub)[0].body.set, { 'mcp.mode': 'read-only' });
    assert.match(await mcp.locator('.cfg-token-note').textContent(), /An access token for AI assistants was made/);
    assert.equal(stub.mcpMode(), 'read-only');
    assert.ok(stub.mcpToken());
  }));

test('server settings: a secret is typed, saved and then only reported as saved; it can be removed', () =>
  withPage(AS_ADMIN, async ({ page, stub }) => {
    let ai = await open(page, 'ai');
    await ai.locator('input[name="ai.api_key"]').fill('sk-typed-once');
    await save(ai).click();
    await ai.locator('.cfg-saved').waitFor();
    assert.deepEqual(puts(stub)[0].body.secrets, { 'ai.api_key': 'sk-typed-once' });
    assert.deepEqual(puts(stub)[0].body.set || {}, {});
    ai = region(page, 'AI features');
    assert.equal(await ai.locator('input[name="ai.api_key"]').inputValue(), '');
    assert.match(await ai.locator('[data-setting="ai.api_key"]').textContent(), /A value is saved; it is not shown\./);
    // the field itself says so, and holds nothing
    const keyInput = ai.locator('input[name="ai.api_key"]');
    assert.deepEqual([await keyInput.getAttribute('placeholder'), await keyInput.inputValue()], ['Saved. Type a new one to replace it.', '']);
    assert.ok(!(await page.content()).includes('sk-typed-once'));
    await ai.locator('input[name="ai.api_key.remove"]').check();
    await save(ai).click();
    await ai.locator('[data-setting="ai.api_key"]', { hasText: 'Nothing is saved yet.' }).waitFor();
    const second = puts(stub)[1].body;
    assert.ok((second.unset || []).includes('ai.api_key') || (second.secrets || {})['ai.api_key'] === null, 'the removal was sent');
  }));

// ---- what the server refuses --------------------------------------------------------------------

test('server settings: a change that would lock everybody out is refused, with what to do, and nothing is saved', () =>
  withPage({ ...AS_ADMIN, allowHttp: [422] }, async ({ page, stub }) => {
    const login = await open(page, 'login');
    await login.locator('input[name="auth.local.enabled"]').uncheck();
    await save(login).click();
    const refused = login.locator('.banner', { hasText: 'Not saved: this would lock you out' });
    await refused.waitFor();
    assert.match(await refused.textContent(), /no login method would be left/i);
    assert.match(await refused.textContent(), /Nothing was changed\. Keep a way for an administrator to log in/);
    assert.ok(await refused.evaluate((b) => b === document.activeElement));
    // the setting whose change causes it (`setting` of the error) is marked
    assert.match(await errorOf(login.locator('input[name="auth.local.enabled"]')), /This change would lock you out\./);
    assert.equal(stub.localOn(), true);
    assert.ok(await save(login).isEnabled());
    // what was chosen is still there to correct
    assert.equal(await login.locator('input[name="auth.local.enabled"]').isChecked(), false);
  }));

test('server settings: a value that is not valid is refused next to its setting', () =>
  withPage({ ...AS_ADMIN, allowHttp: [422, 400] }, async ({ page, stub }) => {
    const reach = await open(page, 'reach');
    const origin = reach.locator('input[name="server.public_origin"]');
    await origin.fill('recipes.example.org');
    await save(reach).click();
    await page.waitForFunction(() => document.querySelector('input[name="server.public_origin"]').getAttribute('aria-invalid') === 'true');
    assert.match(await errorOf(origin), /must start with https:\/\/ or http:\/\//);
    assert.ok(await origin.evaluate((b) => b === document.activeElement));
    assert.equal(await reach.locator('.cfg-saved').count(), 0);
    assert.equal(stub.conf.file.has('server.public_origin'), false);
    // an address that is not the one this page was opened at would lock this browser out
    await origin.fill('https://recipes.example.org');
    await save(reach).click();
    const refused = reach.locator('.banner', { hasText: 'Not saved: this would lock you out' });
    await refused.waitFor();
    assert.match(await refused.textContent(), /127\.0\.0\.1/);
    assert.match(await errorOf(origin), /This change would lock you out\./);
  }));

test('server settings: what was saved is listed in the order of the page, whatever the request said first', () =>
  withPage(asAdmin({ mcpMode: 'read-only' }), async ({ page, stub }) => {
    const mcp = await open(page, 'mcp');
    await mcp.locator('details > summary', { hasText: 'More settings' }).click();
    await mcp.locator('textarea[name="mcp.allowed_origins"]').fill('https://claude.ai');
    await mcp.getByRole('radio', { name: 'Read and write' }).check();
    await save(mcp).click();
    const saved = mcp.locator('.cfg-saved');
    await saved.waitFor();
    assert.deepEqual(Object.keys(puts(stub)[0].body.set).sort(), ['mcp.allowed_origins', 'mcp.mode']);
    assert.match(await saved.textContent(), /^Saved: AI assistants \(MCP\), Web pages that may connect/);
  }));

test('server settings: a setting that became fixed since the page was loaded: the refusal says where to change it', () =>
  withPage({ ...AS_ADMIN, allowHttp: [409, 400] }, async ({ page, stub }) => {
    const ai = await open(page, 'ai');
    stub.conf.fixed['ai.model'] = { value: 'env-model', variable: 'SIMMER_LLM_MODEL' };
    const model = ai.locator('input[name="ai.model"]');
    await model.fill('another-model');
    await save(ai).click();
    await page.waitForFunction(() => document.querySelector('input[name="ai.model"]').getAttribute('aria-invalid') === 'true');
    assert.match(await errorOf(model), /SIMMER_LLM_MODEL/);
    assert.match(await errorOf(model), /It is set where the server is started, so change it there\./);
  }));

// ---- the Test buttons ---------------------------------------------------------------------------

test('server settings: Test the AI endpoint and the directory with what is typed, before saving: a pass and a failure', () =>
  withPage(AS_ADMIN, async ({ page, stub }) => {
    const ai = await open(page, 'ai');
    await ai.getByRole('button', { name: 'Test Model', exact: true }).click();
    await ai.locator('.cfg-field-result .banner', { hasText: 'The test passed' }).waitFor();
    await ai.locator('input[name="ai.base_url"]').fill('http://unreachable.example.org/v1');
    await ai.getByRole('button', { name: 'Test Model', exact: true }).click();
    await ai.locator('.cfg-field-result .banner', { hasText: 'The test failed' }).waitFor();
    assert.match(await ai.locator('.cfg-checks li').first().textContent(), /^Failed: /);
    assert.equal(stub.requests('POST', '/api/settings/test/ai').pop().body.base_url, 'http://unreachable.example.org/v1');

    // the address that was typed for the test is not saved: leaving asks, and it is given up
    const login = await open(page, 'login', { discard: true });
    await login.locator('input[name="auth.ldap.url"]').fill('ldap://ldap.example.org:389');
    await login.locator('input[name="auth.ldap.name_pattern"]').fill('uid={name},dc=example,dc=org');
    await login.locator('input[name=ldap-test-name]').fill('alice');
    await login.locator('input[name=ldap-test-password]').fill('nope');
    await login.getByRole('button', { name: 'Test the directory' }).click();
    await login.locator('.cfg-test-result .banner', { hasText: 'The test failed' }).waitFor();
    await login.locator('input[name=ldap-test-password]').fill('pw');
    await login.getByRole('button', { name: 'Test the directory' }).click();
    await login.locator('.cfg-test-result .banner', { hasText: 'The test passed' }).waitFor();
    assert.equal(puts(stub).length, 0, 'a test saves nothing');
  }));

// ---- who sees the sections ----------------------------------------------------------------------

test('server settings: somebody who is not an administrator does not see the sections, and the settings are not asked for', async () => {
  // a user on a server where everybody logged in may use the administration features
  await withPage({ login: 'Uma', hash: '#/settings', stub: { accounts: ACCOUNTS, access: { preset: 'shared', levels: { admin: 'user' } } }, allowHttp: [403] }, async ({ page, stub }) => {
    await page.locator('.settings-page').waitFor();
    await page.waitForTimeout(200);
    assert.deepEqual(await page.getByRole('navigation', { name: 'Settings sections' }).getByRole('link').allTextContents(), ['People', 'Backup']);
    // the address of one of them leads to the first section this visitor has
    await page.evaluate(() => { location.hash = '#/settings/access'; });
    await page.waitForFunction(() => location.hash === '#/settings/people');
    assert.deepEqual(await page.locator('.settings-page .set-section > h2').allTextContents(), ['People']);
    assert.equal(stub.requests('GET', '/api/settings').length, 0);
    assert.equal(await page.locator('.cfg-form').count(), 0);
  });
  // and the server would refuse them anyway
  await withPage({ login: 'Uma', stub: { accounts: ACCOUNTS } }, async ({ page }) => {
    const r = await page.context().request.get('/api/settings');
    assert.equal(r.status(), 403);
    assert.match((await r.json()).error.message, /only an administrator/);
  });
});

// ---- accessibility ------------------------------------------------------------------------------

for (const colorScheme of ['light', 'dark']) {
  test(`server settings a11y (${colorScheme}): names, labels and contrast, also with an error, a saved report and a fixed setting`, () =>
    withPage(asAdmin({ settings: { file: { 'access.preset': 'shared', 'ai.base_url': 'http://ai.example.org:8080/v1' }, secrets: ['ai.api_key'], fixed: { 'mcp.mode': { value: 'read-only', variable: 'SIMMER_MCP_MODE' } }, restartPending: ['server.bind'] } }, { colorScheme, allowHttp: [422] }), async ({ page }) => {
      // every section is audited as it stands when it is left
      const problems = [];
      const check = async (what) => problems.push(...(await audit(page)).map((x) => `${what}: ${x}`));
      const login = await open(page, 'login');
      await login.locator('input[name="auth.local.enabled"]').uncheck();
      await save(login).click();
      await login.locator('.banner', { hasText: 'lock you out' }).waitFor();
      await check('login');
      const access = await open(page, 'access', { discard: true });
      await access.getByRole('combobox', { name: 'Add notes to recipes' }).selectOption('admin');
      await save(access).click();
      await access.locator('.cfg-saved').waitFor();
      // the toast is still coming in; toasts are audited in a11y.test.cjs
      await page.locator('#toasts .toast').getByRole('button', { name: 'Dismiss' }).click();
      await check('access');
      const ai = await open(page, 'ai');
      await ai.locator('input[name="ai.model"]').fill('my-model');
      await ai.getByRole('button', { name: 'Test Model', exact: true }).click();
      await ai.locator('.cfg-field-result .banner').waitFor();
      await check('ai');
      await ai.locator('input[name="ai.model"]').fill('');   // as it was: nothing to give up when leaving
      for (const id of ['mcp', 'shopping', 'reach', 'storage']) { await open(page, id); await check(id); }
      await (await open(page, 'other')).locator('details > summary').click();
      await check('other');
      assert.deepEqual(problems, []);
    }));
}

// ---- shopping lists -------------------------------------------------------------------------------

test('server settings, shopping lists: off by default; switched on with a unit hint, saved, and GET /api/me follows at once', () =>
  withPage(AS_ADMIN, async ({ page, stub }) => {
    const r = await open(page, 'shopping');
    const on = r.getByRole('checkbox', { name: 'Shopping lists', exact: true });
    const hint = r.getByRole('combobox', { name: 'Units on the lists' });
    assert.equal(await on.isChecked(), false, 'off unless switched on');
    assert.equal(await sourceOf(r, 'shopping.enabled'), 'Not saved: the default applies.');
    assert.equal(await hint.isVisible(), false, 'the unit hint is shown while the lists are on');
    assert.match(await r.textContent(), /Who may see and change the lists is set under "Who may do what"\./);
    assert.deepEqual(await stub.shopping(), { enabled: false, unit_hint: 'off', offline: false });

    await on.check();
    assert.ok(await hint.isVisible());
    assert.equal(await hint.inputValue(), 'off');
    await hint.selectOption('metric');
    await save(r).click();
    await r.locator('.cfg-saved').waitFor();
    assert.match(await r.locator('.cfg-saved').textContent(), /^Saved: Shopping lists, Units on the lists/);
    assert.deepEqual(puts(stub)[0].body.set, { 'shopping.enabled': true, 'shopping.unit_hint': 'metric' });
    assert.deepEqual(stub.shopping(), { enabled: true, unit_hint: 'metric', offline: false });
    const me = await page.evaluate(() => fetch('/api/me').then((x) => x.json()));
    assert.deepEqual(me.shopping, { enabled: true, unit_hint: 'metric', offline: false });
    assert.equal(await sourceOf(r, 'shopping.enabled'), 'Saved in the config file.');

    // off again: only the switch is sent
    await r.getByRole('checkbox', { name: 'Shopping lists', exact: true }).uncheck();
    await save(r).click();
    await waitForRequests(stub, 'PUT', '/api/settings', 2);
    assert.deepEqual(puts(stub)[1].body.set, { 'shopping.enabled': false });
  }));

test('server settings, shopping lists: who may use them is two lines of "Who may do what", never anyone through a preset', () =>
  withPage(AS_ADMIN, async ({ page, stub }) => {
    const access = await open(page, 'access');
    const read = access.getByRole('combobox', { name: 'See the shopping lists' });
    const write = access.getByRole('combobox', { name: 'Change the shopping lists' });
    assert.deepEqual([await read.inputValue(), await write.inputValue()], ['user', 'user']);
    await access.getByRole('radio', { name: 'Open (kiosk)' }).check();
    assert.deepEqual([await read.inputValue(), await write.inputValue()], ['off', 'off'], 'a kiosk keeps the lists closed');
    await access.getByRole('radio', { name: 'Shared' }).check();
    // a kitchen tablet: the lists open to anyone, set by hand, and the page says what that means
    await write.selectOption('anyone');
    assert.match(await access.locator('.cfg-open-note').textContent(), /may change the shopping lists without logging in/);
    await save(access).click();
    await access.locator('.cfg-saved').waitFor();
    assert.equal(stub.levels().shopping_write, 'anyone');
    const me = await page.evaluate(() => fetch('/api/me').then((x) => x.json()));
    assert.equal(me.access.levels.shopping_write, 'anyone');
  }));

test('server settings, shopping lists: the switch given by a variable is shown as fixed', () =>
  withPage(asAdmin({ settings: { file: {}, fixed: { 'shopping.enabled': { value: true, variable: 'SIMMER_SHOPPING_ENABLED' } } } }), async ({ page }) => {
    const r = await open(page, 'shopping');
    const f = r.locator('[data-setting="shopping.enabled"]');
    assert.equal(await f.getAttribute('data-fixed'), 'true');
    assert.equal(await f.locator('.cfg-fixed-value').textContent(), 'Yes');
    assert.match(await f.textContent(), /Set by the environment \(SIMMER_SHOPPING_ENABLED\)/);
    assert.ok(await r.getByRole('combobox', { name: 'Units on the lists' }).isVisible(), 'on: the unit hint can be chosen');
  }));

test('server settings: 400% zoom (320px): no sideways scrolling', () =>
  withPage(asAdmin({}, { viewport: { width: 320, height: 640 } }), async ({ page }) => {
    const wide = () => page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    await page.getByRole('navigation', { name: 'Settings sections' }).getByRole('link', { name: 'People' }).waitFor();
    assert.equal(await wide(), 0, 'the menu scrolls sideways');
    for (const id of Object.keys(TITLES)) {
      const r = await open(page, id);
      if (id === 'other') await r.locator('details > summary').click();
      const sw = await wide();
      assert.equal(sw, 0, `${id} scrolls sideways by ${sw}px`);
    }
  }));
