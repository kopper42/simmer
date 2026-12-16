'use strict';
// AI provider presets in the "AI features" panel (views/config/providers.js): the "Provider"
// picker on the settings page and on the setup screen, from `ai_providers` of GET /api/settings
// and GET /api/setup/state. A preset fills in the address (and models it suggests); nothing new
// is saved. No `ai_providers` (an older server), or an address fixed by the environment: no picker.
const { test, after } = require('node:test');
const { withPage, closeBrowser, assert } = require('./lib/harness.cjs');
const { SETUP_CODE } = require('./lib/stub-server.cjs');
const { AI_PROVIDERS } = require('./lib/stub-setup.cjs');
const { audit } = require('./lib/a11y.cjs');
after(closeBrowser);

const ACCOUNTS = [{ name: 'admin', password: 'adminpass', role: 'admin' }];
const asAdmin = (stub = {}, more = {}) => ({ login: 'admin', hash: '#/settings/ai', ...more, stub: { accounts: ACCOUNTS, ...stub } });
const NAMES = ['Custom, or a model I run myself', ...AI_PROVIDERS.list.map((p) => p.name)];
// a provider file of the administrator's own: suggested models and quirks
const OWN = {
  id: 'kitchen', name: 'Kitchen AI', base_url: 'https://ai.example.org/openai/v1/', needs_key: true, key_url: 'https://ai.example.org/keys',
  model: 'chef-large', vision_model: 'chef-eyes', pictures: true, picture_model: 'chef-paint', quirks: ['no_temperature', 'no_response_format'],
};
const OTHER = { id: 'pantry', name: 'Pantry AI', base_url: 'https://pantry.example.org/v1', needs_key: false, key_url: null, model: 'pantry-1', vision_model: null, pictures: false, picture_model: null, quirks: [] };

const region = (page) => page.getByRole('region', { name: 'AI features', exact: true });
async function openAi(page) {
  const r = region(page);
  await r.locator('.cfg-form').first().waitFor({ state: 'attached' });
  return r;
}
const picker = (r) => r.getByRole('combobox', { name: 'Provider', exact: true });
const picPicker = (r) => r.getByRole('combobox', { name: 'Picture provider', exact: true });
const url = (r) => r.locator('input[name="ai.base_url"]');
const hintOf = (r, key) => r.locator(`[data-setting="${key}"] .hint`).first().textContent();
const options = (sel) => sel.locator('option').allTextContents();
const chosen = (sel) => sel.evaluate((s) => s.options[s.selectedIndex].textContent);
const save = (r) => r.getByRole('button', { name: 'Save', exact: true });
const puts = (stub) => stub.requests('PUT', '/api/settings');

// ---- the settings page -------------------------------------------------------------------------

test('providers: the picker lists the presets; an address of its own shows Custom and today\'s hints', () =>
  withPage(asAdmin(), async ({ page }) => {
    const r = await openAi(page);
    assert.deepEqual(await options(picker(r)), NAMES);
    assert.equal(await chosen(picker(r)), 'Custom, or a model I run myself');
    assert.equal(await url(r).inputValue(), 'http://ai.example.org:8080/v1');
    assert.match(await hintOf(r, 'ai.base_url'), /^Any endpoint that speaks the OpenAI API, usually ending in \/v1\. It can be a model you run yourself\./);
    assert.match(await hintOf(r, 'ai.api_key'), /^Only if the endpoint asks for one\./);
    assert.equal(await r.locator('.cfg-provider-quirks').first().isVisible(), false);
    assert.match(await r.locator('.cfg-provider-field .hint').first().textContent(), /Choosing a provider fills in the address below\. Nothing is saved until you save\./);
    // picture presets: only the ones that serve pictures
    await r.locator('details', { hasText: 'Pictures made by AI: their own endpoint' }).locator('summary').click();
    assert.deepEqual(await options(picPicker(r)), ['Custom, or a model I run myself', ...AI_PROVIDERS.list.filter((p) => p.pictures).map((p) => p.name)]);
    assert.equal(await r.locator('.banner', { hasText: 'provider file' }).count(), 0);
  }));

test('providers: a saved address equal to a preset (trailing slash, other case) shows that preset with its key hint and link', () =>
  withPage(asAdmin({ settings: { file: { 'ai.base_url': 'HTTPS://api.openai.com/v1/', 'ai.model': 'gpt-x' } } }), async ({ page }) => {
    const r = await openAi(page);
    assert.equal(await chosen(picker(r)), 'OpenAI');
    assert.match(await hintOf(r, 'ai.base_url'), /^Filled in from OpenAI\. You can still change it\./);
    assert.match(await hintOf(r, 'ai.api_key'), /^OpenAI needs a key\. Get one at platform\.openai\.com\/api-keys\./);
    const link = r.locator('[data-setting="ai.api_key"] .hint a');
    assert.equal(await link.getAttribute('href'), 'https://platform.openai.com/api-keys');
    assert.equal(await link.getAttribute('target'), '_blank');
    assert.equal(await link.getAttribute('rel'), 'noopener noreferrer');
    // nothing changed, so there is nothing to save
    assert.equal(await url(r).inputValue(), 'HTTPS://api.openai.com/v1/');
  }));

test('providers: choosing a preset fills in the address; Save sends only that, never a key; typing over it goes back to Custom', () =>
  withPage(asAdmin(), async ({ page, stub }) => {
    const r = await openAi(page);
    await picker(r).selectOption({ label: 'Mistral' });
    assert.equal(await url(r).inputValue(), 'https://api.mistral.ai/v1');
    assert.match(await hintOf(r, 'ai.base_url'), /^Filled in from Mistral\./);
    assert.equal(await r.locator('input[name="ai.model"]').inputValue(), 'my-model', 'no suggestion: the model stays');
    await save(r).click();
    await r.locator('.cfg-saved').waitFor();
    const body = puts(stub)[0].body;
    assert.deepEqual(body.set, { 'ai.base_url': 'https://api.mistral.ai/v1' });
    assert.deepEqual(body.secrets || {}, {});
    assert.deepEqual(body.unset || [], []);
    assert.ok(!JSON.stringify(body).includes('provider'), 'the picker is not a setting');
    // typing: back to Custom, and to a preset when the address is one
    const r2 = region(page);
    assert.equal(await chosen(picker(r2)), 'Mistral');
    await url(r2).fill('https://api.mistral.ai/v2');
    assert.equal(await chosen(picker(r2)), 'Custom, or a model I run myself');
    assert.match(await hintOf(r2, 'ai.base_url'), /^Any endpoint that speaks the OpenAI API/);
    assert.match(await hintOf(r2, 'ai.api_key'), /^Only if the endpoint asks for one\./);
    await url(r2).fill('https://api.x.ai/v1/');
    assert.equal(await chosen(picker(r2)), 'xAI');
    // choosing Custom clears nothing
    await picker(r2).selectOption({ label: 'Custom, or a model I run myself' });
    assert.equal(await url(r2).inputValue(), 'https://api.x.ai/v1/');
  }));

test('providers: suggested models fill only empty fields or the previous suggestion; quirks are explained', () =>
  withPage(asAdmin({ settings: { file: { 'ai.base_url': 'http://ai.example.org:8080/v1', 'ai.model': 'my-own-model' } }, aiProviders: { list: [...AI_PROVIDERS.list, OWN, OTHER], file_found: true } }), async ({ page, stub }) => {
    const r = await openAi(page);
    const model = r.locator('input[name="ai.model"]'), vision = r.locator('input[name="ai.vision_model"]');
    assert.equal(await r.locator('.cfg-provider-quirks').first().isVisible(), false);
    await picker(r).selectOption({ label: 'Kitchen AI' });
    assert.equal(await model.inputValue(), 'my-own-model', 'a model that was typed stays');
    assert.equal(await vision.inputValue(), 'chef-eyes', 'an empty field takes the suggestion');
    assert.equal(await r.locator('.cfg-provider-quirks').first().textContent(), 'Simmer leaves out the temperature setting for this provider. Simmer leaves out the JSON answer format for this provider and asks for JSON in the prompt.');
    assert.equal(await r.locator('[data-setting="ai.api_key"] .hint a').getAttribute('href'), 'https://ai.example.org/keys');
    await model.fill('');
    await picker(r).selectOption({ label: 'OpenAI' });
    await picker(r).selectOption({ label: 'Kitchen AI' });
    assert.equal(await model.inputValue(), 'chef-large');
    // another preset replaces the previous one's suggestion, and leaves a field it has none for
    await picker(r).selectOption({ label: 'Pantry AI' });
    assert.equal(await model.inputValue(), 'pantry-1');
    assert.equal(await vision.inputValue(), 'chef-eyes');
    assert.equal(await r.locator('.cfg-provider-quirks').first().isVisible(), false);
    assert.match(await hintOf(r, 'ai.api_key'), /^Only if the endpoint asks for one\./, 'a provider that needs no key keeps the plain hint');
    assert.equal(await r.locator('[data-setting="ai.api_key"] .hint a').count(), 0);
    // the picture picker: its own presets, model and key hint
    await r.locator('details', { hasText: 'Pictures made by AI: their own endpoint' }).locator('summary').click();
    assert.deepEqual((await options(picPicker(r))).slice(-1), ['Kitchen AI']);
    await picPicker(r).selectOption({ label: 'Kitchen AI' });
    assert.equal(await r.locator('input[name="ai.picture_gen.base_url"]').inputValue(), 'https://ai.example.org/openai/v1/');
    assert.equal(await r.locator('input[name="ai.picture_gen.model"]').inputValue(), 'chef-paint');
    assert.match(await hintOf(r, 'ai.picture_gen.api_key'), /^Kitchen AI needs a key\. Get one at ai\.example\.org\/keys\./);
    await save(r).click();
    await r.locator('.cfg-saved').waitFor();
    assert.deepEqual(puts(stub)[0].body.set, {
      'ai.base_url': 'https://pantry.example.org/v1', 'ai.model': 'pantry-1', 'ai.vision_model': 'chef-eyes',
      'ai.picture_gen.base_url': 'https://ai.example.org/openai/v1/', 'ai.picture_gen.model': 'chef-paint',
    });
  }));

test('providers: the picture picker explains picture quirks, the text picker only its own quirks', () =>
  withPage(asAdmin({ aiProviders: { list: [...AI_PROVIDERS.list, OWN, { ...OTHER, id: 'old', name: 'Old Paint', pictures: true, picture_quirks: undefined }] } }), async ({ page }) => {
    const r = await openAi(page);
    const note = r.locator('.cfg-provider-quirks');   // first: the text picker's, last: the picture picker's
    await r.locator('details', { hasText: 'Pictures made by AI: their own endpoint' }).locator('summary').click();
    assert.equal(await note.count(), 2);
    assert.equal(await note.last().isVisible(), false);
    await picPicker(r).selectOption({ label: 'xAI' });
    assert.equal(await note.last().textContent(), 'Simmer leaves out the picture size for this provider, so the size setting has no effect and pictures come in the model\'s own size.');
    await picPicker(r).selectOption({ label: 'OpenAI' });
    assert.equal(await note.last().textContent(), 'Simmer leaves out the answer format of picture requests for this provider.');
    await picPicker(r).selectOption({ label: 'Google Gemini' });
    assert.equal(await note.last().isVisible(), false, 'no picture quirks: no note');
    // Kitchen AI has text quirks only: the picture picker says nothing about them
    await picPicker(r).selectOption({ label: 'Kitchen AI' });
    assert.equal(await note.last().isVisible(), false);
    // a preset without the key (an older server) is as one without picture quirks
    await picPicker(r).selectOption({ label: 'Old Paint' });
    assert.equal(await chosen(picPicker(r)), 'Old Paint');
    assert.equal(await note.last().isVisible(), false);
    // the text picker: no picture note for the same presets
    for (const name of ['xAI', 'OpenAI', 'Google Gemini']) {
      await picker(r).selectOption({ label: name });
      assert.equal(await note.first().isVisible(), false, name);
    }
  }));

test('providers: a key link that is not a web address is not shown; no picture presets, no picture picker', () =>
  withPage(asAdmin({ aiProviders: { list: [{ ...OTHER, needs_key: true, key_url: 'javascript:alert(1)' }] } }), async ({ page }) => {
    const r = await openAi(page);
    await picker(r).selectOption({ label: 'Pantry AI' });
    assert.match(await hintOf(r, 'ai.api_key'), /^Pantry AI needs a key\./);
    assert.equal(await r.locator('[data-setting="ai.api_key"] .hint a').count(), 0);
    await r.locator('details', { hasText: 'Pictures made by AI: their own endpoint' }).locator('summary').click();
    assert.equal(await picPicker(r).count(), 0);
    assert.equal(await r.locator('input[name="ai.picture_gen.base_url"]').count(), 1);
  }));

test('providers: an older server without ai_providers, or an address the environment fixes: no picker', async () => {
  await withPage(asAdmin({ aiProviders: null }), async ({ page }) => {
    const r = await openAi(page);
    assert.equal(await r.locator('select.cfg-provider').count(), 0);
    assert.match(await hintOf(r, 'ai.base_url'), /^Any endpoint that speaks the OpenAI API, usually ending in \/v1\./);
    assert.match(await hintOf(r, 'ai.api_key'), /^Only if the endpoint asks for one\./);
  });
  await withPage(asAdmin({ settings: { fixed: { 'ai.base_url': { value: 'https://api.openai.com/v1', variable: 'SIMMER_LLM_BASE_URL' } } } }), async ({ page }) => {
    const r = await openAi(page);
    await r.locator('[data-setting="ai.base_url"][data-fixed="true"]').waitFor();
    assert.equal(await picker(r).count(), 0);
    await r.locator('details', { hasText: 'Pictures made by AI: their own endpoint' }).locator('summary').click();
    assert.equal(await picPicker(r).count(), 1, 'the picture endpoint is not fixed, so its picker is there');
  });
});

test('providers: a provider file that could not be used is said once, and the built-in list is offered', () =>
  withPage(asAdmin({ aiProviders: { file: '/data/ai-providers.toml', file_found: true, file_error: 'line 3: base_url is not a web address' } }), async ({ page }) => {
    const r = await openAi(page);
    const warn = r.locator('.banner-warn');
    assert.equal(await warn.count(), 1);
    assert.equal(await warn.locator('.banner-msg').textContent(), 'The provider file /data/ai-providers.toml could not be used: Line 3: base_url is not a web address. The built-in list is shown.');
    assert.deepEqual(await options(picker(r)), NAMES);
  }));

for (const colorScheme of ['light', 'dark']) {
  test(`providers a11y (${colorScheme}): the picker, a preset's hints and quirk note, the file warning`, () =>
    withPage(asAdmin({ aiProviders: { list: [OWN, ...AI_PROVIDERS.list], file: '/data/ai-providers.toml', file_error: 'it could not be read' } }, { colorScheme }), async ({ page }) => {
      const r = await openAi(page);
      await picker(r).selectOption({ label: 'Kitchen AI' });
      await r.locator('details', { hasText: 'Pictures made by AI: their own endpoint' }).locator('summary').click();
      await picPicker(r).selectOption({ label: 'OpenAI' });
      // keyboard: the picker is reached with Tab from the switch above it
      await page.locator('input[name="ai.enabled"]').focus();
      await page.keyboard.press('Tab');
      assert.ok(await picker(r).evaluate((s) => s === document.activeElement));
      assert.deepEqual(await audit(page), []);
    }));
}

// ---- the setup screen --------------------------------------------------------------------------

const SETUP = (setup = {}, stub = {}) => ({ stub: { setup, ...stub }, allowHttp: [503] });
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

test('providers in setup: a preset fills in the address and the key is typed; finishing sends the address, the model and the key', () =>
  withPage(SETUP(), async ({ page, stub }) => {
    const s = await toAiStep(page);
    await s.locator('input[name="ai.enabled"]').check();
    assert.deepEqual(await options(picker(s)), NAMES);
    assert.equal(await chosen(picker(s)), 'Custom, or a model I run myself');
    assert.match(await s.locator('.cfg-provider-field .hint').first().textContent(), /Nothing is saved until you finish setup\./);
    await picker(s).selectOption({ label: 'Google Gemini' });
    assert.equal(await s.locator('input[name="ai.base_url"]').inputValue(), 'https://generativelanguage.googleapis.com/v1beta/openai');
    assert.match(await hintOf(s, 'ai.api_key'), /^Google Gemini needs a key\. Get one at aistudio\.google\.com\/apikey\./);
    await s.locator('input[name="ai.api_key"]').fill('sk-typed-in-setup');
    await s.locator('input[name="ai.model"]').fill('gemini-model');
    for (let i = 0; i < 6 && (await step(page).getAttribute('data-step')) !== 'summary'; i++) await step(page).getByRole('button', { name: 'Continue', exact: true }).click();
    await step(page).getByRole('button', { name: 'Finish setup' }).click();
    await page.getByRole('heading', { name: 'Simmer is set up' }).waitFor();
    const sent = stub.finished.body;
    assert.equal(sent.set['ai.base_url'], 'https://generativelanguage.googleapis.com/v1beta/openai');
    assert.equal(sent.set['ai.model'], 'gemini-model');
    assert.deepEqual(sent.secrets, { 'ai.api_key': 'sk-typed-in-setup' });
    assert.ok(!JSON.stringify(sent).includes('provider'));
  }));

test('providers in setup: no picker without ai_providers or with an address fixed by the environment; the file problem is not shown here', async () => {
  await withPage(SETUP({}, { aiProviders: null }), async ({ page }) => {
    const s = await toAiStep(page);
    assert.equal(await s.locator('select.cfg-provider').count(), 0);
  });
  await withPage(SETUP({ fixed: { 'ai.base_url': { value: 'https://api.openai.com/v1', variable: 'SIMMER_LLM_BASE_URL' } } }), async ({ page }) => {
    const s = await toAiStep(page);
    assert.equal(await picker(s).count(), 0);
  });
  await withPage(SETUP({}, { aiProviders: { file_error: 'it could not be read' } }), async ({ page }) => {
    const s = await toAiStep(page);
    await s.locator('input[name="ai.enabled"]').check();
    assert.deepEqual(await options(picker(s)), NAMES);
    assert.equal(await s.locator('.banner', { hasText: 'provider file' }).count(), 0);
  });
});
