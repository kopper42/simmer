'use strict';
// The models an AI endpoint offers, in the "AI features" panel (views/config/models.js): the
// list is read by itself (POST .../test/ai with list_only, which asks no model) when the fields
// come into view, when the address or key was changed, and when a provider is picked. Beside each
// model field a "Choose…" button opens one dialog with the list; the field stays a text field.
const { test, after } = require('node:test');
const { withPage, closeBrowser, assert } = require('./lib/harness.cjs');
const { SETUP_CODE } = require('./lib/stub-server.cjs');
const { audit } = require('./lib/a11y.cjs');
after(closeBrowser);

const ACCOUNTS = [{ name: 'admin', password: 'adminpass', role: 'admin' }];
const asAdmin = (stub = {}, more = {}) => ({ login: 'admin', hash: '#/settings/ai', ...more, stub: { accounts: ACCOUNTS, ...stub } });
const MODELS = ['zeta-large', 'Alpha-mini', 'beta-vision', 'alpha-10', 'alpha-9'];
const SORTED = ['alpha-9', 'alpha-10', 'Alpha-mini', 'beta-vision', 'zeta-large'];

const region = (page) => page.getByRole('region', { name: 'AI features', exact: true });
async function openAi(page) {
  const r = region(page);
  await r.locator('.cfg-form').first().waitFor({ state: 'attached' });
  return r;
}
const choose = (r, key) => r.locator(`[data-setting="${key}"] button.cfg-model-choose`);
const field = (r, key) => r.locator(`input[name="${key}"]`);
const status = (r, n = 0) => r.locator('.cfg-models-status').nth(n);
const ready = (page, n = 0) => page.waitForFunction((i) => (document.querySelectorAll('.cfg-models-status')[i] || { textContent: '' }).textContent.startsWith('The endpoint offers'), n);
const dlg = (page) => page.locator('dialog.cfg-model-dialog[open]');
const listed = (d) => d.locator('.cfg-model-name').allTextContents();
const said = (d) => d.locator('.cfg-model-said').textContent();
const asks = (stub) => stub.requests('POST', '/api/settings/test/ai').map((q) => q.body);
const save = (r) => r.getByRole('button', { name: 'Save', exact: true });

test('models: the list is read by itself, without asking a model; the dialog offers it in order and writes the field', () =>
  withPage(asAdmin({ aiModels: MODELS }), async ({ page, stub }) => {
    const r = await openAi(page);
    await ready(page);
    assert.deepEqual(asks(stub), [{ base_url: 'http://ai.example.org:8080/v1', list_only: true }], 'one call: the list only, no model, no key');
    assert.equal(await status(r).textContent(), 'The endpoint offers 5 models. Pick one with "Choose…", or type a name.');
    await choose(r, 'ai.model').click();
    const d = dlg(page);
    assert.equal(await d.locator('.dialog-title').textContent(), 'Model');
    assert.equal(await d.locator('.cfg-model-from').textContent(), 'From http://ai.example.org:8080/v1');
    assert.deepEqual(await listed(d), SORTED);
    assert.equal(await said(d), '5 models');
    assert.equal(await d.locator('.is-current').count(), 0, 'the field holds a name the endpoint does not list');
    assert.ok(await d.locator('.cfg-model-find').evaluate((e) => e === document.activeElement), 'the search box has the focus');
    assert.equal(asks(stub).length, 1, 'opening the dialog asks nothing again');
    await d.getByRole('button', { name: 'beta-vision', exact: true }).click();
    await d.waitFor({ state: 'detached' });
    assert.equal(await field(r, 'ai.model').inputValue(), 'beta-vision');
    assert.ok(await choose(r, 'ai.model').evaluate((e) => e === document.activeElement), 'the focus is back on the button');
    // the same dialog for the second field, with its own title
    await choose(r, 'ai.vision_model').click();
    assert.equal(await dlg(page).locator('.dialog-title').textContent(), 'Model for pictures and video');
    await dlg(page).getByRole('button', { name: 'alpha-10', exact: true }).click();
    await save(r).click();
    await r.locator('.cfg-saved').waitFor();
    assert.deepEqual(stub.requests('PUT', '/api/settings')[0].body.set, { 'ai.model': 'beta-vision', 'ai.vision_model': 'alpha-10' });
  }));

test('models: the dialog marks the model in use, narrows the list as one types, and works from the keyboard', () =>
  withPage(asAdmin({ aiModels: MODELS, settings: { file: { 'ai.base_url': 'http://ai.example.org:8080/v1', 'ai.model': 'alpha-9' } } }), async ({ page }) => {
    const r = await openAi(page);
    await ready(page);
    await choose(r, 'ai.model').click();
    const d = dlg(page);
    assert.equal(await d.locator('.is-current .cfg-model-name').textContent(), 'alpha-9');
    assert.equal(await d.locator('.is-current').getAttribute('aria-current'), 'true');
    assert.match(await d.locator('.is-current').textContent(), /In use$/);
    await d.locator('.cfg-model-find').fill('ALPHA');
    assert.deepEqual(await listed(d), ['alpha-9', 'alpha-10', 'Alpha-mini']);
    assert.equal(await said(d), '3 of 5 models');
    await d.locator('.cfg-model-find').fill('nothing like it');
    assert.equal(await said(d), 'No model has that in its name.');
    assert.equal(await d.locator('.cfg-model-list').isVisible(), false);
    // arrow keys move through the list; Enter in the box takes the only match
    await d.locator('.cfg-model-find').fill('alpha');
    await page.keyboard.press('ArrowDown');
    await page.keyboard.press('ArrowDown');
    assert.equal(await page.evaluate(() => document.activeElement.querySelector('.cfg-model-name').textContent), 'alpha-10');
    await page.keyboard.press('ArrowUp');
    await page.keyboard.press('ArrowUp');
    assert.ok(await d.locator('.cfg-model-find').evaluate((e) => e === document.activeElement));
    await d.locator('.cfg-model-find').fill('zeta');
    await page.keyboard.press('Enter');
    await d.waitFor({ state: 'detached' });
    assert.equal(await field(r, 'ai.model').inputValue(), 'zeta-large');
    // Escape changes nothing; a typed name stays as typed
    await field(r, 'ai.model').fill('a-model-not-listed');
    await choose(r, 'ai.model').click();
    await page.keyboard.press('Escape');
    await dlg(page).waitFor({ state: 'detached' });
    assert.equal(await field(r, 'ai.model').inputValue(), 'a-model-not-listed');
  }));

test('models: a changed address or key is asked again when the field is left; a provider at once; never half an address', () =>
  withPage(asAdmin({ aiModels: MODELS }), async ({ page, stub }) => {
    const r = await openAi(page);
    await ready(page);
    await field(r, 'ai.base_url').press('End');
    await field(r, 'ai.base_url').pressSequentially('/extra', { delay: 5 });
    assert.equal(asks(stub).length, 1, 'nothing while typing');
    await field(r, 'ai.model').focus();
    await page.waitForFunction(() => document.querySelector('.cfg-models-status').textContent.startsWith('The endpoint offers'));
    await page.waitForTimeout(100);
    assert.deepEqual(asks(stub)[1], { base_url: 'http://ai.example.org:8080/v1/extra', list_only: true });
    // a key
    await field(r, 'ai.api_key').fill('sk-typed');
    await field(r, 'ai.model').focus();
    await page.waitForFunction(() => document.querySelector('.cfg-models-status').textContent.startsWith('The endpoint offers'));
    await page.waitForTimeout(100);
    assert.deepEqual(asks(stub)[2], { base_url: 'http://ai.example.org:8080/v1/extra', api_key: 'sk-typed', list_only: true });
    // a provider
    await r.getByRole('combobox', { name: 'Provider', exact: true }).selectOption({ label: 'OpenRouter' });
    await page.waitForFunction(() => document.querySelector('.cfg-models-status').textContent.startsWith('The endpoint offers'));
    await page.waitForTimeout(100);
    assert.deepEqual(asks(stub)[3], { base_url: 'https://openrouter.ai/api/v1', api_key: 'sk-typed', list_only: true });
    assert.equal(asks(stub).length, 4);
  }));

test('models: an endpoint that cannot be listed says why, on the page and in the dialog; reading again is offered; the field still works', () =>
  withPage(asAdmin({ settings: { file: { 'ai.base_url': 'http://locked.example.org/v1', 'ai.model': 'my-model' } } }), async ({ page, stub }) => {
    const r = await openAi(page);
    await page.waitForFunction(() => /could not be listed/.test(document.querySelector('.cfg-models-status').textContent));
    assert.equal(await status(r).textContent(), 'The models could not be listed: The endpoint answered 401: it wants a key, or does not accept this one. You can still type a name.');
    await choose(r, 'ai.model').click();
    const d = dlg(page);
    await page.waitForFunction(() => /could not be listed/.test(document.querySelector('dialog[open] .cfg-model-said').textContent));
    assert.equal(asks(stub).length, 2, 'opening the dialog after a failure asks again');
    assert.equal(await d.locator('.cfg-model-list').isVisible(), false);
    assert.equal(await d.locator('.cfg-model-find').isDisabled(), true);
    // with a key typed, "Read the list again" gets the list
    await d.getByRole('button', { name: 'Cancel', exact: true }).click();
    await field(r, 'ai.api_key').fill('sk-now');
    await choose(r, 'ai.model').click();
    await dlg(page).locator('.cfg-model-name').first().waitFor();
    assert.deepEqual(await listed(dlg(page)), ['my-model', 'my-vision-model']);
    await dlg(page).getByRole('button', { name: 'Read the list again', exact: true }).click();
    await page.waitForTimeout(150);
    assert.deepEqual(asks(stub).at(-1), { base_url: 'http://locked.example.org/v1', api_key: 'sk-now', list_only: true });
    await page.keyboard.press('Escape');
    await field(r, 'ai.model').fill('typed-anyway');
    assert.equal(await field(r, 'ai.model').inputValue(), 'typed-anyway');
  }));

test('models: nothing is asked while the AI features are off, or for another section of the settings', async () => {
  await withPage(asAdmin({ aiModels: MODELS, settings: { file: { 'ai.enabled': false, 'ai.base_url': 'http://ai.example.org:8080/v1', 'ai.model': 'my-model' } } }), async ({ page, stub }) => {
    const r = await openAi(page);
    await page.waitForTimeout(300);
    assert.equal(asks(stub).length, 0);
    await r.locator('input[name="ai.enabled"]').check();
    await ready(page);
    assert.equal(asks(stub).length, 1);
  });
  await withPage(asAdmin({ aiModels: MODELS }, { hash: '#/settings/people' }), async ({ page, stub }) => {
    await page.getByRole('region', { name: 'People', exact: true }).waitFor();
    await page.waitForTimeout(300);
    assert.equal(asks(stub).length, 0);
  });
});

test('models: the picture endpoint has its own list and the same dialog, read when its fields come into view', () =>
  withPage(asAdmin({ aiModels: MODELS, settings: { file: { 'ai.base_url': 'http://ai.example.org:8080/v1', 'ai.model': 'my-model', 'ai.picture_gen.base_url': 'http://paint.example.org/v1', 'ai.picture_gen.model': 'zeta-large' } } }), async ({ page, stub }) => {
    const r = await openAi(page);
    await ready(page);
    assert.equal(asks(stub).some((b) => b.kind === 'pictures'), false, 'not before its fields are in view');
    await field(r, 'ai.picture_gen.base_url').scrollIntoViewIfNeeded();
    await ready(page, 1);
    assert.deepEqual(asks(stub).find((b) => b.kind === 'pictures'), { base_url: 'http://paint.example.org/v1', kind: 'pictures', list_only: true });
    await choose(r, 'ai.picture_gen.model').click();
    const d = dlg(page);
    assert.equal(await d.locator('.dialog-title').textContent(), 'Picture model');
    assert.equal(await d.locator('.cfg-model-from').textContent(), 'From http://paint.example.org/v1');
    assert.equal(await d.locator('.is-current .cfg-model-name').textContent(), 'zeta-large');
    await d.getByRole('button', { name: 'Alpha-mini', exact: true }).click();
    assert.equal(await field(r, 'ai.picture_gen.model').inputValue(), 'Alpha-mini');
  }));

test('models: no button for a model the environment fixes', () =>
  withPage(asAdmin({ aiModels: MODELS, settings: { file: { 'ai.base_url': 'http://ai.example.org:8080/v1' }, fixed: { 'ai.model': { value: 'fixed-model', variable: 'SIMMER_LLM_MODEL' } } } }), async ({ page }) => {
    const r = await openAi(page);
    await ready(page);
    assert.equal(await choose(r, 'ai.model').count(), 0);
    assert.equal(await choose(r, 'ai.vision_model').count(), 1);
  }));

// ---- the test of the picture endpoint -----------------------------------------------------------

const PIC = 'Pictures made by AI: their own endpoint';
const picPart = (r) => r.locator('details', { hasText: PIC });
const picTest = (r) => picPart(r).getByRole('button', { name: 'Test the picture endpoint', exact: true });
const picResult = (r) => picPart(r).locator('.cfg-test-result');
const tests = (stub, path = '/api/settings/test/ai') => stub.requests('POST', path).map((q) => q.body).filter((b) => !b.list_only);
const NOT_A_PICTURE = 'This checks the address and the model name. It does not make a picture.';
const KEY_TOO = 'This checks the address, the key and the model name. It does not make a picture.';
const NOT_CHECKED = 'The key was not checked for certain: a provider can list its models without a key, and this test does not make a picture.';
const withPictures = (file = {}) => asAdmin({ aiModels: MODELS, settings: { file: { 'ai.base_url': 'http://ai.example.org:8080/v1', 'ai.model': 'my-model', ...file } } });

test('picture test: the button is in the picture part; without an address it marks the field and asks nothing', () =>
  withPage(withPictures(), async ({ page, stub }) => {
    const r = await openAi(page);
    await ready(page);
    assert.equal(await picTest(r).isVisible(), false, 'the part is folded away');
    await picPart(r).locator('summary').click();
    // under the fields and the line about the models
    assert.ok(await picTest(r).evaluate((b) => !!(b.compareDocumentPosition(b.closest('details').querySelector('.cfg-models-status')) & Node.DOCUMENT_POSITION_PRECEDING)));
    await picTest(r).click();
    const url = field(r, 'ai.picture_gen.base_url');
    await page.waitForFunction(() => document.querySelector('input[name="ai.picture_gen.base_url"]').getAttribute('aria-invalid') === 'true');
    assert.ok(await url.evaluate((e) => e === document.activeElement), 'the field has the focus');
    assert.match(await picPart(r).locator('[data-setting="ai.picture_gen.base_url"] .field-error').textContent(), /Enter the address of the picture endpoint first\./);
    await page.waitForTimeout(100);
    assert.deepEqual(tests(stub), [], 'no test was sent');
    assert.equal(await picResult(r).textContent(), '');
  }));

test('picture test: it sends the picture address, model and key typed, never list_only; a pass names the models, fills the chooser, and says no picture is made', () =>
  withPage(withPictures({ 'ai.picture_gen.base_url': 'http://paint.example.org/v1', 'ai.picture_gen.model': 'my-model' }), async ({ page, stub }) => {
    const r = await openAi(page);
    await ready(page);
    await field(r, 'ai.picture_gen.base_url').scrollIntoViewIfNeeded();
    await ready(page, 1);
    await picPart(r).locator('input[name="ai.picture_gen.api_key"]').fill('sk-paint');
    await picTest(r).click();
    await picResult(r).locator('.banner', { hasText: 'The test passed' }).waitFor();
    assert.deepEqual(tests(stub), [{ kind: 'pictures', base_url: 'http://paint.example.org/v1', model: 'my-model', api_key: 'sk-paint' }]);
    assert.deepEqual(await picResult(r).locator('.cfg-checks li').allTextContents(), [
      'Passed: The endpoint answers and lists 2 models.', 'Passed: The model my-model is offered.',
      NOT_CHECKED, 'The endpoint offers: my-model, my-vision-model.', NOT_A_PICTURE]);
    assert.equal(await picResult(r).locator('.cfg-checks li[data-note]').textContent(), NOT_CHECKED, 'the server says the key was not checked');
    assert.equal(await r.locator('.cfg-ai > .cfg-sub > .cfg-test-block .cfg-test-result').textContent(), '', 'the text test shows nothing');
    // the chooser now offers what the test found
    await choose(r, 'ai.picture_gen.model').click();
    assert.deepEqual(await listed(dlg(page)), ['my-model', 'my-vision-model']);
  }));

test('picture test: a model the endpoint does not list fails; with no model the address and key are still checked', () =>
  withPage(withPictures({ 'ai.picture_gen.base_url': 'http://paint.example.org/v1', 'ai.picture_gen.model': 'zeta-large' }), async ({ page, stub }) => {
    const r = await openAi(page);
    await picTest(r).click();
    await picResult(r).locator('.banner', { hasText: 'The test failed' }).waitFor();
    assert.deepEqual(tests(stub), [{ kind: 'pictures', base_url: 'http://paint.example.org/v1', model: 'zeta-large' }]);
    assert.deepEqual(await picResult(r).locator('.cfg-checks li[data-check]').allTextContents(), ['Passed: The endpoint answers and lists 2 models.', 'Failed: The endpoint does not list a model named zeta-large.']);
    assert.match(await picResult(r).textContent(), /It does not make a picture\./);
    await field(r, 'ai.picture_gen.model').fill('');
    await picTest(r).click();
    await picResult(r).locator('.banner', { hasText: 'The test passed' }).waitFor();
    assert.deepEqual(tests(stub)[1], { kind: 'pictures', base_url: 'http://paint.example.org/v1' });
  }));

const OPENROUTER = 'https://openrouter.ai/api/v1';
const SHARED = 'Empty: the key of the AI endpoint above is used, because the address is the same.';
const sharedLine = (r) => picPart(r).locator('[data-setting="ai.picture_gen.api_key"] .cfg-key-shared');

test('picture test: where the provider can check the key it is checked, and the result says so', () =>
  withPage(withPictures({ 'ai.picture_gen.base_url': OPENROUTER, 'ai.picture_gen.model': 'my-model' }), async ({ page, stub }) => {
    const r = await openAi(page);
    await ready(page);
    const key = picPart(r).locator('input[name="ai.picture_gen.api_key"]');
    await key.fill('sk-or-good');
    await picTest(r).click();
    await picResult(r).locator('.banner', { hasText: 'The test passed' }).waitFor();
    assert.deepEqual(await picResult(r).locator('.cfg-checks li').allTextContents(), [
      'Passed: The endpoint answers and lists 2 models.', 'Passed: The model my-model is offered.', 'Passed: OpenRouter accepts the key.',
      'The endpoint offers: my-model, my-vision-model.', KEY_TOO]);
    // a key the provider does not accept
    await key.fill('sk-or-wrong');
    await picTest(r).click();
    await picResult(r).locator('.banner', { hasText: 'The test failed' }).waitFor();
    assert.equal(await picResult(r).locator('li[data-check="key"]').textContent(), 'Failed: OpenRouter answered 401: it does not accept this key.');
    // no key at all
    await key.fill('');
    await picTest(r).click();
    await picResult(r).locator('li[data-check="key"]', { hasText: 'no key is set' }).waitFor();
    assert.equal(await picResult(r).locator('li[data-check="key"]').textContent(), 'Failed: No key is set for this endpoint, and OpenRouter needs one.');
    assert.equal(tests(stub).length, 3);
  }));

test('picture key: a line under the field says when the key of the AI endpoint is used, and only then', () =>
  withPage(asAdmin({ aiModels: MODELS, settings: { file: { 'ai.base_url': OPENROUTER, 'ai.model': 'my-model', 'ai.picture_gen.base_url': OPENROUTER + '/', 'ai.picture_gen.model': 'my-model' }, secrets: ['ai.api_key'] } }), async ({ page, stub }) => {
    const r = await openAi(page);
    await ready(page);
    // the same address (a trailing / does not count), no picture key, a key for the AI endpoint
    await sharedLine(r).waitFor();
    assert.equal(await sharedLine(r).textContent(), SHARED);
    assert.match(await picPart(r).locator('[data-setting="ai.picture_gen.api_key"] .cfg-secret-state').textContent(), /Nothing is saved yet\./, 'the picture key is not said to be set');
    // the test says the key of the AI endpoint was used
    await picTest(r).click();
    await picResult(r).locator('.banner', { hasText: 'The test passed' }).waitFor();
    assert.deepEqual(await picResult(r).locator('.cfg-checks li[data-note]').allTextContents(), ['No key is set for the picture endpoint, so the key of the AI endpoint above is used: the address is the same.']);
    assert.equal(await picResult(r).locator('li[data-check="key"]').textContent(), 'Passed: OpenRouter accepts the key.');
    assert.deepEqual(tests(stub), [{ kind: 'pictures', base_url: OPENROUTER + '/', model: 'my-model' }], 'no key is sent from the browser');
    // a picture key typed: the line goes
    const key = picPart(r).locator('input[name="ai.picture_gen.api_key"]');
    await key.fill('sk-own');
    await sharedLine(r).waitFor({ state: 'hidden' });
    await key.fill('');
    await sharedLine(r).waitFor();
    // another picture address: the line goes
    await field(r, 'ai.picture_gen.base_url').fill('http://paint.example.org/v1');
    await sharedLine(r).waitFor({ state: 'hidden' });
    // the same address again, but the key of the AI endpoint to be removed: nothing to use
    await field(r, 'ai.picture_gen.base_url').fill('HTTPS://OpenRouter.ai/api/v1');
    await sharedLine(r).waitFor();
    await r.locator('input[name="ai.api_key.remove"]').check();
    await sharedLine(r).waitFor({ state: 'hidden' });
  }));

test('picture key: no line without a key for the AI endpoint, or with a picture key saved', () =>
  withPage(asAdmin({ aiModels: MODELS, settings: { file: { 'ai.base_url': OPENROUTER, 'ai.model': 'my-model', 'ai.picture_gen.base_url': OPENROUTER, 'ai.picture_gen.model': 'my-model' }, secrets: ['ai.api_key', 'ai.picture_gen.api_key'] } }), async ({ page }) => {
    const r = await openAi(page);
    await ready(page);
    await picPart(r).locator('input[name="ai.picture_gen.api_key"]').waitFor();
    assert.equal(await sharedLine(r).isVisible(), false, 'a picture key of its own is saved');
    // removing the saved picture key: the AI endpoint's key would be used
    await picPart(r).locator('input[name="ai.picture_gen.api_key.remove"]').check();
    await sharedLine(r).waitFor();
  }));

for (const colorScheme of ['light', 'dark']) {
  test(`models a11y (${colorScheme}): the buttons, the status line and the dialog`, () =>
    withPage(asAdmin({ aiModels: MODELS, settings: { file: { 'ai.base_url': 'http://ai.example.org:8080/v1', 'ai.model': 'alpha-9' } } }, { colorScheme }), async ({ page }) => {
      const r = await openAi(page);
      await ready(page);
      assert.equal(await choose(r, 'ai.model').getAttribute('aria-label'), 'Model: choose from the models the endpoint offers');
      assert.deepEqual(await audit(page), []);
      await choose(r, 'ai.model').click();
      await dlg(page).locator('.is-current').waitFor();
      await dlg(page).evaluate((d) => Promise.all(d.getAnimations().map((a) => a.finished)));   // the opening animation fades it in
      assert.deepEqual(await audit(page), []);
    }));
}

for (const colorScheme of ['light', 'dark']) {
  test(`picture test a11y (${colorScheme}): the opened picture part with a result`, () =>
    withPage({ ...withPictures({ 'ai.picture_gen.base_url': 'http://paint.example.org/v1', 'ai.picture_gen.model': 'zeta-large' }), colorScheme }, async ({ page }) => {
      const r = await openAi(page);
      await picTest(r).click();
      await picResult(r).locator('.banner').waitFor();
      await page.waitForFunction(() => document.querySelectorAll('.cfg-models-status')[1].textContent.startsWith('The endpoint offers'));
      assert.deepEqual(await audit(page), []);
    }));

  test(`picture key a11y (${colorScheme}): the line about the key of the AI endpoint and a note in the result`, () =>
    withPage(asAdmin({ aiModels: MODELS, settings: { file: { 'ai.base_url': OPENROUTER, 'ai.model': 'my-model', 'ai.picture_gen.base_url': OPENROUTER, 'ai.picture_gen.model': 'my-model' }, secrets: ['ai.api_key'] } }, { colorScheme }), async ({ page }) => {
      const r = await openAi(page);
      await ready(page);
        await sharedLine(r).waitFor();
      await picTest(r).click();
      await picResult(r).locator('.cfg-checks li[data-note]').waitFor();
      await page.waitForFunction(() => document.querySelectorAll('.cfg-models-status')[1].textContent.startsWith('The endpoint offers'));
      assert.deepEqual(await audit(page), []);
    }));
}

// ---- the setup screen --------------------------------------------------------------------------

const step = (page) => page.locator('.setup-step:not([hidden])');
async function toAiStep(page) {
  await page.getByRole('textbox', { name: 'Setup code' }).fill(SETUP_CODE);
  await page.getByRole('button', { name: 'Continue', exact: true }).click();
  await page.locator('.setup-quick-card').waitFor();
  await page.getByRole('button', { name: 'More options' }).click();
  for (let i = 0; i < 12 && (await step(page).getAttribute('data-step')) !== 'ai'; i++) {
    if ((await step(page).getAttribute('data-step')) === 'admin') {
      await step(page).locator('input[name=admin-password]').fill('a long enough password');
      await step(page).locator('input[name=admin-password-again]').fill('a long enough password');
    }
    await step(page).getByRole('button', { name: 'Continue', exact: true }).click();
  }
  assert.equal(await step(page).getAttribute('data-step'), 'ai');
  return step(page);
}

test('models in setup: nothing is asked without an address; a picked provider is asked with the setup code and its models are offered', () =>
  withPage({ stub: { setup: {}, aiModels: MODELS }, allowHttp: [503] }, async ({ page, stub }) => {
    const s = await toAiStep(page);
    await s.locator('input[name="ai.enabled"]').check();
    await page.waitForTimeout(200);
    assert.equal(stub.requests('POST', '/api/setup/test/ai').length, 0);
    await s.getByRole('combobox', { name: 'Provider', exact: true }).selectOption({ label: 'Mistral' });
    await ready(page);
    assert.deepEqual(stub.requests('POST', '/api/setup/test/ai').map((q) => q.body), [{ base_url: 'https://api.mistral.ai/v1', list_only: true }]);
    await choose(s, 'ai.model').click();
    await dlg(page).getByRole('button', { name: 'alpha-9', exact: true }).click();
    assert.equal(await s.locator('input[name="ai.model"]').inputValue(), 'alpha-9');
  }));


test('picture test in setup: the button is in the picture part and asks with the setup code', () =>
  withPage({ stub: { setup: {} }, allowHttp: [503] }, async ({ page, stub }) => {
    const s = await toAiStep(page);
    await s.locator('input[name="ai.enabled"]').check();
    await picPart(s).locator('summary').click();
    await picTest(s).click();
    assert.equal(await field(s, 'ai.picture_gen.base_url').getAttribute('aria-invalid'), 'true');
    await field(s, 'ai.picture_gen.base_url').fill('http://paint.example.org/v1');
    await field(s, 'ai.picture_gen.model').fill('my-model');
    await picTest(s).click();
    await picResult(s).locator('.banner', { hasText: 'The test passed' }).waitFor();
    assert.deepEqual(tests(stub, '/api/setup/test/ai'), [{ kind: 'pictures', base_url: 'http://paint.example.org/v1', model: 'my-model' }]);
    assert.match(await picResult(s).textContent(), /It does not make a picture\./);
  }));
