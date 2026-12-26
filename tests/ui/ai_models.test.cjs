'use strict';
// The models an AI endpoint offers, in the "AI features" panel (views/config/models.js): the
// list is read by itself (POST .../test/ai with list_only, which asks no model) when the fields
// come into view, when the address or key was changed, and when a provider is picked. Beside each
// model field a "Choose…" button opens one dialog with the list; the field stays a plain text
// field. Each model field, and the second address, has its own "Test" (views/config/fieldtest.js);
// a model picked in the dialog is tested at once, and a line at the end of the section says which
// features are ready.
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
const ready = (page, n = 0) => page.waitForFunction((i) => (document.querySelectorAll('.cfg-models-status')[i] || { textContent: '' }).textContent.startsWith('The endpoint answers'), n);
const testBtn = (r, key) => r.locator(`[data-setting="${key}"] button.cfg-field-test`);
const result = (r, key) => r.locator(`[data-setting="${key}"] .cfg-field-result`);
const summary = (r) => r.locator('.cfg-ai-summary');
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
    assert.equal(await status(r).textContent(), 'The endpoint answers: it offers 5 models. Pick one with "Choose…", or type a name.');
    assert.equal(await status(r).getAttribute('data-state'), 'ready');
    assert.equal(await r.locator('datalist').count(), 0, 'no suggestions list: the arrow it drew did nothing "Choose…" does not');
    assert.equal(await field(r, 'ai.model').getAttribute('list'), null);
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
    // picking closes the dialog; the model picked is tested at once, under its field
    await d.waitFor({ state: 'detached' });
    assert.equal(await field(r, 'ai.model').inputValue(), 'beta-vision');
    await result(r, 'ai.model').locator('.banner', { hasText: 'The test passed' }).waitFor();
    assert.deepEqual(asks(stub)[1], { base_url: 'http://ai.example.org:8080/v1', part: 'text', model: 'beta-vision' });
    assert.equal(await result(r, 'ai.model').locator('li[data-check="model"]').textContent(), 'Passed: The model beta-vision answered a test task correctly in 1.2 s.');
    assert.ok(await choose(r, 'ai.model').evaluate((e) => e === document.activeElement), 'the focus is back on the button');
    // the same dialog for the second field, with its own title; its test shows a picture
    await choose(r, 'ai.vision_model').click();
    assert.equal(await dlg(page).locator('.dialog-title').textContent(), 'Model for pictures and video');
    await dlg(page).getByRole('button', { name: 'alpha-10', exact: true }).click();
    await result(r, 'ai.vision_model').locator('.banner', { hasText: 'The test failed' }).waitFor();
    assert.deepEqual(asks(stub)[2], { base_url: 'http://ai.example.org:8080/v1', part: 'vision', vision_model: 'alpha-10' });
    assert.match(await result(r, 'ai.vision_model').locator('li[data-check="vision"]').textContent(), /^Failed: The model alpha-10 answered, but did not see the test picture/);
    assert.equal(await result(r, 'ai.model').locator('.banner', { hasText: 'The test passed' }).count(), 1, 'the answer of the other field stays');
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
    await result(r, 'ai.model').locator('.banner').waitFor();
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
    await page.waitForFunction(() => document.querySelector('.cfg-models-status').textContent.startsWith('The endpoint answers'));
    await page.waitForTimeout(100);
    assert.deepEqual(asks(stub)[1], { base_url: 'http://ai.example.org:8080/v1/extra', list_only: true });
    // a key
    await field(r, 'ai.api_key').fill('sk-typed');
    await field(r, 'ai.model').focus();
    await page.waitForFunction(() => document.querySelector('.cfg-models-status').textContent.startsWith('The endpoint answers'));
    await page.waitForTimeout(100);
    assert.deepEqual(asks(stub)[2], { base_url: 'http://ai.example.org:8080/v1/extra', api_key: 'sk-typed', list_only: true });
    // a provider
    await r.getByRole('combobox', { name: 'Provider', exact: true }).selectOption({ label: 'OpenRouter' });
    await page.waitForFunction(() => document.querySelector('.cfg-models-status').textContent.startsWith('The endpoint answers'));
    await page.waitForTimeout(100);
    assert.deepEqual(asks(stub)[3], { base_url: 'https://openrouter.ai/api/v1', api_key: 'sk-typed', list_only: true });
    assert.equal(asks(stub).length, 4);
  }));

test('models: an endpoint that cannot be listed says why, on the page and in the dialog; reading again is offered; the field still works', () =>
  withPage(asAdmin({ settings: { file: { 'ai.base_url': 'http://locked.example.org/v1', 'ai.model': 'my-model' } } }), async ({ page, stub }) => {
    const r = await openAi(page);
    await page.waitForFunction(() => /could not be listed/.test(document.querySelector('.cfg-models-status').textContent));
    assert.equal(await status(r).textContent(), 'The models could not be listed: The endpoint answered 401: it wants a key, or does not accept this one. Check the address and the key. You can still type a name.');
    assert.equal(await status(r).getAttribute('data-state'), 'failed');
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
    assert.deepEqual(await listed(dlg(page)), ['my-model', 'my-vision-model'], 'the embedding model the list names is not offered for text');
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
    // tested at once: the name check, never a picture
    await result(r, 'ai.picture_gen.model').locator('.banner').waitFor();
    assert.deepEqual(asks(stub).at(-1), { kind: 'pictures', base_url: 'http://paint.example.org/v1', model: 'Alpha-mini' });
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
const picTest = (r) => picPart(r).getByRole('button', { name: 'Test Picture model', exact: true });
const picResult = (r) => result(r, 'ai.picture_gen.model');
const tests = (stub, path = '/api/settings/test/ai') => stub.requests('POST', path).map((q) => q.body).filter((b) => !b.list_only);
const NOT_A_PICTURE = 'This checks the address and the model name. To be sure, make a test picture.';
const KEY_TOO = 'This checks the address, the key and the model name. To be sure, make a test picture.';
const NOT_CHECKED = 'The key was not checked for certain: a provider can list its models without a key, and this test does not make a picture.';
// the endpoint lists what the real server's recording lists: my-model, my-vision-model (reads pictures), my-embedder
const withPictures = (file = {}, stub = {}) => asAdmin({ ...stub, settings: { file: { 'ai.base_url': 'http://ai.example.org:8080/v1', 'ai.model': 'my-model', ...file } } });

test('picture test: the button is beside the picture model; without an address it marks the field and asks nothing', () =>
  withPage(withPictures(), async ({ page, stub }) => {
    const r = await openAi(page);
    await ready(page);
    assert.equal(await picTest(r).isVisible(), false, 'the part is folded away');
    await picPart(r).locator('summary').click();
    // in the row of the field, after "Choose…"
    assert.deepEqual(await picPart(r).locator('[data-setting="ai.picture_gen.model"] .cfg-model-row > *').evaluateAll((es) => es.map((e) => (e.tagName === 'INPUT' ? 'input' : e.textContent.trim()))), ['input', 'Choose…', 'Test']);
    await picTest(r).click();
    const url = field(r, 'ai.picture_gen.base_url');
    await page.waitForFunction(() => document.querySelector('input[name="ai.picture_gen.base_url"]').getAttribute('aria-invalid') === 'true');
    assert.ok(await url.evaluate((e) => e === document.activeElement), 'the field has the focus');
    assert.match(await picPart(r).locator('[data-setting="ai.picture_gen.base_url"] .field-error').textContent(), /Enter the address of the picture endpoint first\./);
    await page.waitForTimeout(100);
    assert.deepEqual(tests(stub), [], 'no test was sent');
    assert.equal(await picResult(r).textContent(), '');
  }));

test('the picture endpoint has its fields in the order of the text endpoint: address, key, model', () =>
  withPage(withPictures({}), async ({ page }) => {
    const r = await openAi(page);
    await ready(page);
    const order = (root, prefix) => root.locator(`[data-setting^="${prefix}"]`).evaluateAll((es) => es.map((e) => e.dataset.setting));
    assert.deepEqual((await order(picPart(r), 'ai.picture_gen.')).slice(0, 3), ['ai.picture_gen.base_url', 'ai.picture_gen.api_key', 'ai.picture_gen.model']);
    const text = (await order(r, 'ai.')).filter((k) => ['ai.base_url', 'ai.api_key', 'ai.model'].includes(k));
    assert.deepEqual(text, ['ai.base_url', 'ai.api_key', 'ai.model']);
  }));

test('picture test: it sends the picture address, model and key typed, never list_only; a pass says no picture is made', () =>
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
      'Passed: The endpoint answers and lists 3 models.', 'Passed: The model my-model is offered.',
      NOT_CHECKED, NOT_A_PICTURE]);
    assert.equal(await picResult(r).locator('.cfg-checks li[data-note]').textContent(), NOT_CHECKED, 'the server says the key was not checked');
    assert.equal(await result(r, 'ai.model').textContent(), '', 'the text model shows nothing');
    // the chooser offers the models that may make pictures, the rest behind "Show all"
    await choose(r, 'ai.picture_gen.model').click();
    assert.deepEqual(await listed(dlg(page)), ['my-model']);
    assert.equal(await dlg(page).locator('.cfg-model-said').textContent(), '1 model that fit, of 3');
    await dlg(page).getByRole('button', { name: 'Show all (2 more)', exact: true }).click();
    assert.deepEqual(await listed(dlg(page)), ['my-embedder', 'my-model', 'my-vision-model']);
    assert.deepEqual(await dlg(page).locator('.cfg-model-kinds').allTextContents(), ['embeddings', 'text, reads pictures']);
  }));

test('picture test: a model the endpoint does not list fails; with no model the address and key are still checked', () =>
  withPage(withPictures({ 'ai.picture_gen.base_url': 'http://paint.example.org/v1' }), async ({ page, stub }) => {
    const r = await openAi(page);
    // typed, not saved: an empty field is then no model (with a saved one the server would test that)
    await field(r, 'ai.picture_gen.model').fill('zeta-large');
    await picTest(r).click();
    await picResult(r).locator('.banner', { hasText: 'The test failed' }).waitFor();
    assert.deepEqual(tests(stub), [{ kind: 'pictures', base_url: 'http://paint.example.org/v1', model: 'zeta-large' }]);
    assert.deepEqual(await picResult(r).locator('.cfg-checks li[data-check]').allTextContents(), ['Passed: The endpoint answers and lists 3 models.', 'Failed: The endpoint does not list a model named zeta-large.']);
    assert.match(await picResult(r).textContent(), /To be sure, make a test picture\./);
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
      'Passed: The endpoint answers and lists 3 models.', 'Passed: The model my-model is offered.', 'Passed: OpenRouter accepts the key.', KEY_TOO]);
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
  withPage(asAdmin({ settings: { file: { 'ai.base_url': OPENROUTER, 'ai.model': 'my-model', 'ai.picture_gen.base_url': OPENROUTER + '/', 'ai.picture_gen.model': 'my-model' }, secrets: ['ai.api_key'] } }), async ({ page, stub }) => {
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
      await page.waitForFunction(() => document.querySelectorAll('.cfg-models-status')[1].textContent.startsWith('The endpoint answers'));
      assert.deepEqual(await audit(page), []);
    }));

  test(`picture key a11y (${colorScheme}): the line about the key of the AI endpoint and a note in the result`, () =>
    withPage(asAdmin({ aiModels: MODELS, settings: { file: { 'ai.base_url': OPENROUTER, 'ai.model': 'my-model', 'ai.picture_gen.base_url': OPENROUTER, 'ai.picture_gen.model': 'my-model' }, secrets: ['ai.api_key'] } }, { colorScheme }), async ({ page }) => {
      const r = await openAi(page);
      await ready(page);
        await sharedLine(r).waitFor();
      await picTest(r).click();
      await picResult(r).locator('.cfg-checks li[data-note]').waitFor();
      await page.waitForFunction(() => document.querySelectorAll('.cfg-models-status')[1].textContent.startsWith('The endpoint answers'));
      assert.deepEqual(await audit(page), []);
    }));
}

// ---- a Test for each model, and the line that says which features are ready ----------------------

const NOT_YET = ' Press "Test" beside a model to check it.';
const FALLBACK = 'ai.base_url_fallback';
const openMore = (r) => r.locator('summary', { hasText: 'More settings' }).click();

test('reasoning for recipe drafts: a choice of three under "More settings", saved like any other setting', () =>
  withPage(asAdmin({ aiModels: MODELS }), async ({ page, stub }) => {
    const r = await openAi(page);
    await openMore(r);
    const reasoning = r.locator('select[name="ai.draft_reasoning"]');
    assert.equal(await r.locator('[data-setting="ai.draft_reasoning"] label').first().textContent(), 'Reasoning for recipe drafts');
    assert.deepEqual(await reasoning.locator('option').allTextContents(), ['As the model is set up', 'Off (enable_thinking: false)', 'Low (reasoning_effort: low)']);
    assert.equal(await reasoning.inputValue(), 'default');
    await reasoning.selectOption('off');
    await save(r).click();
    await r.locator('.cfg-saved').waitFor();
    assert.deepEqual(stub.requests('PUT', '/api/settings')[0].body.set, { 'ai.draft_reasoning': 'off' });
  }));

test('field tests: each model has its own Test; the line at the end says which features are ready, which are not, which are not tested', () =>
  withPage(withPictures({ 'ai.vision_model': 'my-model', 'ai.base_url_fallback': 'http://ai2.example.org:8080/v1' }), async ({ page, stub }) => {
    const r = await openAi(page);
    await ready(page);
    assert.equal(await testBtn(r, 'ai.model').getAttribute('aria-label'), 'Test Model');
    assert.equal(await summary(r).textContent(), 'Not tested yet: Ask, smart scaling, drafts from text and web pages, shopping list suggestions, drafts from pictures and video, the second endpoint.' + NOT_YET);
    await testBtn(r, 'ai.model').click();
    await result(r, 'ai.model').locator('.banner', { hasText: 'The test passed' }).waitFor();
    assert.deepEqual(tests(stub), [{ base_url: 'http://ai.example.org:8080/v1', part: 'text', model: 'my-model' }]);
    assert.equal(await summary(r).locator('.cfg-ready').textContent(), 'Ready: Ask, smart scaling, drafts from text and web pages, shopping list suggestions.');
    assert.equal(await summary(r).locator('.cfg-not-tested').textContent(), 'Not tested yet: drafts from pictures and video, the second endpoint.' + NOT_YET);
    // the model for pictures and video does not read pictures
    await testBtn(r, 'ai.vision_model').click();
    await result(r, 'ai.vision_model').locator('.banner', { hasText: 'The test failed' }).waitFor();
    assert.deepEqual(tests(stub)[1], { base_url: 'http://ai.example.org:8080/v1', part: 'vision', vision_model: 'my-model' });
    assert.equal(await result(r, 'ai.vision_model').locator('li[data-check="vision"]').textContent(),
      'Failed: The model my-model answered, but did not see the test picture of three coloured stripes (it said “{"colours":[]}”): it does not seem to read pictures.');
    assert.equal(await summary(r).locator('.cfg-not-ready').textContent(), 'Will not work until this is fixed: drafts from pictures and video.');
    // the second address, in "More settings", is tested with the model for text
    await openMore(r);
    await testBtn(r, FALLBACK).click();
    await result(r, FALLBACK).locator('.banner', { hasText: 'The test passed' }).waitFor();
    assert.deepEqual(tests(stub)[2], { base_url: 'http://ai.example.org:8080/v1', base_url_fallback: 'http://ai2.example.org:8080/v1', part: 'fallback', model: 'my-model' });
    assert.equal(await result(r, FALLBACK).locator('li[data-note]').count(), 0, 'another machine: no note');
    // the right model for pictures: everything is ready
    await field(r, 'ai.vision_model').fill('my-vision-model');
    await testBtn(r, 'ai.vision_model').click();
    await result(r, 'ai.vision_model').locator('.banner', { hasText: 'The test passed' }).waitFor();
    assert.equal(await summary(r).textContent(), 'Ready: Ask, smart scaling, drafts from text and web pages, shopping list suggestions, drafts from pictures and video, the second endpoint.');
    // a feature switched off is not named
    await r.locator('input[name="ai.features.ask"]').uncheck();
    assert.equal(await summary(r).textContent(), 'Ready: smart scaling, drafts from text and web pages, shopping list suggestions, drafts from pictures and video, the second endpoint.');
    // no model for pictures and video: nothing said about drafts from pictures
    await field(r, 'ai.vision_model').fill('');
    assert.equal(await summary(r).textContent(), 'Ready: smart scaling, drafts from text and web pages, shopping list suggestions, the second endpoint.');
    assert.equal(await r.getByRole('button', { name: 'Test the AI endpoint' }).count(), 0, 'no test for the whole group');
  }));

test('field tests: a model the endpoint does not serve fails with its own words; a model for something else is said to be so', () =>
  withPage(withPictures({}, { aiServes: ['my-vision-model'] }), async ({ page }) => {
    const r = await openAi(page);
    await ready(page);
    await testBtn(r, 'ai.model').click();
    await result(r, 'ai.model').locator('.banner', { hasText: 'The test failed' }).waitFor();
    assert.match(await result(r, 'ai.model').locator('li[data-check="model"]').textContent(), /^Failed: The model my-model did not answer: The AI service returned 404 Not Found: \{"error":"no router for requested model"\}\. The endpoint does not serve a model by this name, even if it lists it/);
    assert.equal(await summary(r).locator('.cfg-not-ready').textContent(), 'Will not work until this is fixed: Ask, smart scaling, drafts from text and web pages, shopping list suggestions.');
    await field(r, 'ai.model').fill('my-embedder');
    await testBtn(r, 'ai.model').click();
    await result(r, 'ai.model').locator('li[data-check="model"]', { hasText: 'embeddings' }).waitFor();
    assert.equal(await result(r, 'ai.model').locator('li[data-check="model"]').textContent(), 'Failed: The endpoint lists my-embedder as a model for embeddings (search), not for text.');
  }));

test('field tests: a changed value says "Not tested since the change"; put back, the answer comes back', () =>
  withPage(withPictures({ 'ai.vision_model': 'my-vision-model' }), async ({ page }) => {
    const r = await openAi(page);
    await ready(page);
    await testBtn(r, 'ai.vision_model').click();
    await result(r, 'ai.vision_model').locator('.banner', { hasText: 'The test passed' }).waitFor();
    await field(r, 'ai.vision_model').fill('my-model');
    assert.equal(await result(r, 'ai.vision_model').textContent(), 'Not tested since the change.');
    assert.equal(await summary(r).locator('.cfg-not-tested').textContent(), 'Not tested yet: Ask, smart scaling, drafts from text and web pages, shopping list suggestions, drafts from pictures and video.' + NOT_YET);
    // the address is one of the values the answer was for
    await field(r, 'ai.vision_model').fill('my-vision-model');
    await result(r, 'ai.vision_model').locator('.banner', { hasText: 'The test passed' }).waitFor();
    await field(r, 'ai.base_url').fill('http://other.example.org/v1');
    assert.equal(await result(r, 'ai.vision_model').textContent(), 'Not tested since the change.');
    // the other field was never tested: nothing under it
    assert.equal(await result(r, 'ai.model').textContent(), '');
  }));

test('field tests: without a model nothing is sent and the field says why', () =>
  withPage(withPictures({ 'ai.base_url_fallback': 'http://ai2.example.org:8080/v1' }), async ({ page, stub }) => {
    const r = await openAi(page);
    await ready(page);
    await testBtn(r, 'ai.vision_model').click();
    await page.waitForFunction(() => document.querySelector('input[name="ai.vision_model"]').getAttribute('aria-invalid') === 'true');
    assert.match(await r.locator('[data-setting="ai.vision_model"] .field-error').textContent(), /Enter the name of the model first, or pick one with "Choose…"\./);
    await field(r, 'ai.model').fill('');
    await openMore(r);
    await testBtn(r, FALLBACK).click();
    await page.waitForFunction(() => document.querySelector('input[name="ai.model"]').getAttribute('aria-invalid') === 'true');
    assert.match(await r.locator('[data-setting="ai.model"] .field-error').textContent(), /the second address is tested with it/);
    await page.waitForTimeout(100);
    assert.deepEqual(tests(stub), []);
  }));

test('field tests: a second address on the same machine is said not to help; one that does not answer fails', () =>
  withPage(withPictures({ 'ai.base_url_fallback': 'http://ai.example.org:9090/v1' }), async ({ page }) => {
    const r = await openAi(page);
    await ready(page);
    await openMore(r);
    await testBtn(r, FALLBACK).click();
    await result(r, FALLBACK).locator('.banner', { hasText: 'The test passed' }).waitFor();
    assert.equal(await result(r, FALLBACK).locator('li[data-note]').textContent(), 'The fallback address is the same machine as the main address, so it does not help when that machine is down.');
    await field(r, FALLBACK).fill('http://unreachable.example.org/v1');
    assert.equal(await result(r, FALLBACK).textContent(), 'Not tested since the change.');
    await testBtn(r, FALLBACK).click();
    await result(r, FALLBACK).locator('.banner', { hasText: 'The test failed' }).waitFor();
    assert.equal(await summary(r).locator('.cfg-not-ready').textContent(), 'Will not work until this is fixed: the second endpoint.');
  }));

test('models: the dialog of a text field offers the models that fit it, the rest behind "Show all"', () =>
  withPage(withPictures(), async ({ page }) => {
    const r = await openAi(page);
    await ready(page);
    await choose(r, 'ai.vision_model').click();
    const d = dlg(page);
    assert.deepEqual(await listed(d), ['my-model', 'my-vision-model'], 'the list says nothing about my-model, so it is offered');
    assert.equal(await said(d), '2 models that fit, of 3');
    assert.deepEqual(await d.locator('.cfg-model-kinds').allTextContents(), ['text, reads pictures']);
    await d.getByRole('button', { name: 'Show all (1 more)', exact: true }).click();
    assert.deepEqual(await listed(d), ['my-embedder', 'my-model', 'my-vision-model']);
    assert.equal(await d.locator('.is-unfit .cfg-model-name').textContent(), 'my-embedder');
    await d.getByRole('button', { name: 'Show only the models that fit', exact: true }).click();
    assert.deepEqual(await listed(d), ['my-model', 'my-vision-model']);
    await d.getByRole('button', { name: 'my-vision-model', exact: true }).click();
    await result(r, 'ai.vision_model').locator('.banner', { hasText: 'The test passed' }).waitFor();
    assert.equal(await result(r, 'ai.vision_model').locator('li[data-check="vision"]').textContent(), 'Passed: The model my-vision-model read a test picture correctly in 1.2 s.');
  }));

// a proxy that lists names it serves only without their prefix (llama-swap behind another)
const PREFIXED = { aiModels: ['org/alpha', 'beta'], aiModelInfo: [], aiServes: ['alpha', 'beta'], aiSees: ['alpha'] };

test('models: a picked name the endpoint serves only without its prefix is replaced by that name, and tested again', () =>
  withPage(withPictures({}, PREFIXED), async ({ page, stub }) => {
    const r = await openAi(page);
    await ready(page);
    await choose(r, 'ai.vision_model').click();
    await dlg(page).getByRole('button', { name: 'org/alpha', exact: true }).click();
    const out = result(r, 'ai.vision_model');
    await out.locator('.banner', { hasText: 'The test passed' }).waitFor();
    assert.equal(await field(r, 'ai.vision_model').inputValue(), 'alpha');
    assert.equal(await out.locator('.cfg-model-switched').textContent(), 'The endpoint lists org/alpha, but answers only to alpha, so the field now says alpha.');
    assert.equal(await out.locator('li[data-check="vision"]').textContent(), 'Passed: The model alpha read a test picture correctly in 1.2 s.');
    assert.deepEqual(asks(stub).slice(1), [
      { base_url: 'http://ai.example.org:8080/v1', part: 'vision', vision_model: 'org/alpha' },
      { base_url: 'http://ai.example.org:8080/v1', part: 'vision', vision_model: 'alpha' }]);
    assert.equal(await summary(r).locator('.cfg-ready').textContent(), 'Ready: drafts from pictures and video.', 'the answer counts for the name now in the field');
  }));

test('field tests: a typed name the endpoint serves only without its prefix gets a button that puts that name in the field and tests it', () =>
  withPage(withPictures({ 'ai.model': 'org/alpha' }, PREFIXED), async ({ page, stub }) => {
    const r = await openAi(page);
    await ready(page);
    await testBtn(r, 'ai.model').click();
    const out = result(r, 'ai.model');
    await out.locator('.banner', { hasText: 'The test failed' }).waitFor();
    assert.equal(await field(r, 'ai.model').inputValue(), 'org/alpha', 'a test of a typed name changes nothing by itself');
    assert.equal(await out.locator('li[data-check="model"]').textContent(), 'Failed: The endpoint lists org/alpha, but does not serve that name; it answers to alpha (correctly, in 1.2 s). Use alpha instead.');
    await out.getByRole('button', { name: 'Use alpha for Model', exact: true }).click();
    assert.equal(await field(r, 'ai.model').inputValue(), 'alpha');
    await out.locator('.banner', { hasText: 'The test passed' }).waitFor();
    assert.deepEqual(tests(stub).at(-1), { base_url: 'http://ai.example.org:8080/v1', part: 'text', model: 'alpha' });
  }));

// ---- one test at a time, and the time it has taken -------------------------------------------

const waitLine = (r, key) => result(r, key).locator('.cfg-test-waiting');

test('field tests: one at a time; the one that waits says whose test it waits for; the seconds and the limit are shown', () =>
  withPage(withPictures({ 'ai.vision_model': 'my-vision-model' }), async ({ page, stub }) => {
    const r = await openAi(page);
    await ready(page);
    const release = stub.holdAiTests();
    await testBtn(r, 'ai.model').click();
    await page.waitForFunction(() => /^Checking…/.test((document.querySelector('[data-setting="ai.model"] .cfg-test-waiting') || {}).textContent || ''));
    assert.match(await waitLine(r, 'ai.model').textContent(), /^Checking… 0 s so far, the limit is 180 s\. Loading a model can take a minute the first time\.$/);
    assert.equal(await waitLine(r, 'ai.model').locator('[role="status"]').textContent(), 'Checking…', 'only the words are a live region, not the seconds');
    await testBtn(r, 'ai.vision_model').click();
    assert.equal(await waitLine(r, 'ai.vision_model').textContent(), 'Waiting for the test of Model to finish…');
    assert.ok(await testBtn(r, 'ai.vision_model').isDisabled(), 'its button is busy while it waits');
    // the seconds count up while the model is asked
    await page.waitForFunction(() => /^Checking… [1-9]\d* s so far/.test(document.querySelector('[data-setting="ai.model"] .cfg-test-waiting').textContent));
    assert.equal(stub.aiHeld, 1, 'the second test was not sent yet');
    release();
    await result(r, 'ai.model').locator('.banner', { hasText: 'The test passed' }).waitFor();
    await result(r, 'ai.vision_model').locator('.banner', { hasText: 'The test passed' }).waitFor();
    assert.deepEqual(tests(stub).map((b) => b.part), ['text', 'vision'], 'in the order asked, one after the other');
    assert.equal(await summary(r).locator('.cfg-ready').textContent(), 'Ready: Ask, smart scaling, drafts from text and web pages, shopping list suggestions, drafts from pictures and video.');
  }));

test('field tests: a field picked again while its test waits is tested only with the newest pick', () =>
  withPage(withPictures(), async ({ page, stub }) => {
    const r = await openAi(page);
    await ready(page);
    const release = stub.holdAiTests();
    await testBtn(r, 'ai.model').click();
    await waitLine(r, 'ai.model').waitFor();
    for (const name of ['my-model', 'my-vision-model']) {
      await choose(r, 'ai.vision_model').click();
      await dlg(page).getByRole('button', { name, exact: true }).click();
      await dlg(page).waitFor({ state: 'detached' });
      assert.equal(await waitLine(r, 'ai.vision_model').textContent(), 'Waiting for the test of Model to finish…');
    }
    release();
    await result(r, 'ai.vision_model').locator('.banner', { hasText: 'The test passed' }).waitFor();
    assert.deepEqual(tests(stub).map((b) => b.vision_model || b.model), ['my-model', 'my-vision-model'], 'the first pick of the vision model was never sent');
  }));

test('field tests: a field picked again while its test runs waits for that request to end, and shows only the newest answer', () =>
  withPage(withPictures({}, { aiServes: ['my-model'] }), async ({ page, stub }) => {
    const r = await openAi(page);
    await ready(page);
    const release = stub.holdAiTests();
    await choose(r, 'ai.model').click();
    await dlg(page).getByRole('button', { name: 'my-vision-model', exact: true }).click();
    await page.waitForFunction(() => /^Checking my-vision-model…/.test((document.querySelector('[data-setting="ai.model"] .cfg-test-waiting') || {}).textContent || ''));
    await choose(r, 'ai.model').click();
    await dlg(page).getByRole('button', { name: 'my-model', exact: true }).click();
    assert.equal(await waitLine(r, 'ai.model').textContent(), 'Waiting for the test of the model picked before to finish…');
    release();
    await result(r, 'ai.model').locator('.banner', { hasText: 'The test passed' }).waitFor();
    assert.deepEqual(tests(stub).map((b) => b.model), ['my-vision-model', 'my-model'], 'the request that had started was not broken off');
    assert.equal(await result(r, 'ai.model').locator('.banner').count(), 1);
    assert.equal(await result(r, 'ai.model').locator('li[data-check="model"]').textContent(), 'Passed: The model my-model answered a test task correctly in 1.2 s.');
  }));

test('test picture: it waits for a model test that runs', () =>
  withPage(withPictures({ 'ai.picture_gen.base_url': 'http://paint.example.org/v1', 'ai.picture_gen.model': 'my-model' }), async ({ page, stub }) => {
    const r = await openAi(page);
    await ready(page);
    const release = stub.holdAiTests();
    await testBtn(r, 'ai.model').click();
    await waitLine(r, 'ai.model').waitFor();
    await picPart(r).getByRole('button', { name: 'Make a test picture', exact: true }).click();
    await page.waitForTimeout(200);
    assert.equal(stub.aiHeld, 1, 'the picture is asked for only after the model test');
    release();
    await picPart(r).locator('.cfg-picture-make img.cfg-test-picture').waitFor();
    assert.deepEqual(tests(stub).map((b) => (b.make_picture ? 'picture' : b.part)), ['text', 'picture']);
  }));

// ---- "Make a test picture" ---------------------------------------------------------------------

const makePicture = (r) => picPart(r).getByRole('button', { name: 'Make a test picture', exact: true });
const madeResult = (r) => picPart(r).locator('.cfg-picture-make .cfg-test-result');

test('test picture: a separate button makes one picture and shows it; the plain test never does', () =>
  withPage(withPictures({ 'ai.picture_gen.base_url': 'http://paint.example.org/v1', 'ai.picture_gen.model': 'my-model' }), async ({ page, stub }) => {
    const r = await openAi(page);
    assert.match(await summary(r).locator('.cfg-not-tested').textContent(), /, pictures made by AI\. /);
    await picTest(r).click();
    await picResult(r).locator('.banner').waitFor();
    assert.equal(tests(stub)[0].make_picture, undefined);
    // a passed name check alone does not make pictures "ready"
    assert.match(await summary(r).locator('.cfg-not-tested').textContent(), /, pictures made by AI \(make a test picture to be sure\)\. /);
    assert.equal(await picPart(r).locator('.cfg-picture-cost').textContent(), 'Makes one small picture with these settings and shows it. A paid service charges for it as for any picture.');
    await makePicture(r).click();
    await madeResult(r).locator('.banner', { hasText: 'The test passed' }).waitFor();
    assert.equal(await summary(r).locator('.cfg-ready').textContent(), 'Ready: pictures made by AI.');
    assert.deepEqual(tests(stub)[1], { kind: 'pictures', make_picture: true, base_url: 'http://paint.example.org/v1', model: 'my-model' });
    assert.equal(await madeResult(r).locator('li[data-check="picture"]').textContent(), 'Passed: The model my-model made a test picture in 1.2 s.');
    const img = madeResult(r).locator('img.cfg-test-picture');
    assert.match(await img.getAttribute('src'), /^data:image\/jpeg;base64,/);
    assert.equal(await img.getAttribute('alt'), 'The test picture: a bowl of tomato soup, if the model followed the prompt');
    assert.ok(await img.evaluate((i) => i.complete && i.naturalWidth > 0), 'the picture loads');
  }));

test('test picture: a hosted provider is named as charging; a failure says why; without a model nothing is sent', () =>
  withPage(withPictures({ 'ai.picture_gen.base_url': OPENROUTER, 'ai.picture_gen.model': 'my-model' }, { aiPictureFails: true }), async ({ page, stub }) => {
    const r = await openAi(page);
    assert.equal(await picPart(r).locator('.cfg-picture-cost').textContent(), 'Makes one small picture with these settings and shows it. OpenRouter charges for each picture it makes.');
    await picPart(r).locator('input[name="ai.picture_gen.api_key"]').fill('sk-or-good');
    await makePicture(r).click();
    await madeResult(r).locator('.banner', { hasText: 'The test failed' }).waitFor();
    assert.equal(await madeResult(r).locator('li[data-check="picture"]').textContent(), 'Failed: No picture was made: the endpoint answered 500 Internal Server Error: the model crashed.');
    assert.equal(await madeResult(r).locator('img').count(), 0);
    assert.equal(await summary(r).locator('.cfg-not-ready').textContent(), 'Will not work until this is fixed: pictures made by AI.');
    await field(r, 'ai.picture_gen.model').fill('');
    await makePicture(r).click();
    await page.waitForFunction(() => document.querySelector('input[name="ai.picture_gen.model"]').getAttribute('aria-invalid') === 'true');
    assert.equal(tests(stub).length, 1, 'nothing more was sent');
  }));

test('test picture: the button does not move when the picture models are listed as the part comes into view', () =>
  withPage(withPictures({ 'ai.picture_gen.base_url': 'http://paint.example.org/v1', 'ai.picture_gen.model': 'my-model' }), async ({ page, stub }) => {
    const r = await openAi(page);
    await ready(page);
    const asked = () => asks(stub).filter((b) => b.list_only && b.kind === 'pictures').length;
    // how far the button is below the top of its part
    const place = () => picPart(r).evaluate((d) => Math.round(d.querySelector('.cfg-picture-make button').getBoundingClientRect().top - d.getBoundingClientRect().top));
    assert.equal(asked(), 0, 'the part is below the screen: its list is not read yet');
    const before = await place();
    await makePicture(r).scrollIntoViewIfNeeded();
    await ready(page, 1);
    assert.equal(asked(), 1);
    assert.equal(await place(), before, 'the status line had its room before it had its text');
  }));

for (const colorScheme of ['light', 'dark']) {
  test(`field tests a11y (${colorScheme}): answers under the fields, a changed field, the summary, a test picture`, () =>
    withPage({ ...withPictures({ 'ai.vision_model': 'my-model', 'ai.picture_gen.base_url': 'http://paint.example.org/v1', 'ai.picture_gen.model': 'my-model' }), colorScheme }, async ({ page }) => {
      const r = await openAi(page);
      await ready(page);
      await testBtn(r, 'ai.model').click();
      await result(r, 'ai.model').locator('.banner').waitFor();
      await testBtn(r, 'ai.vision_model').click();
      await result(r, 'ai.vision_model').locator('.banner', { hasText: 'The test failed' }).waitFor();
      await field(r, 'ai.model').fill('my-vision-model');
      await result(r, 'ai.model').locator('.cfg-untested').waitFor();
      // the picture models are listed once their part is in view; the click waits for that
      await makePicture(r).scrollIntoViewIfNeeded();
      await ready(page, 1);
      await makePicture(r).click();
      await madeResult(r).locator('img').waitFor();
      await summary(r).locator('.cfg-not-ready').waitFor();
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
    await result(s, 'ai.model').locator('.banner').waitFor();
    assert.deepEqual(stub.requests('POST', '/api/setup/test/ai').map((q) => q.body).at(-1), { base_url: 'https://api.mistral.ai/v1', part: 'text', model: 'alpha-9' });
  }));


test('picture test in setup: the button is beside the picture model and asks with the setup code', () =>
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
    assert.match(await picResult(s).textContent(), /To be sure, make a test picture\./);
  }));
