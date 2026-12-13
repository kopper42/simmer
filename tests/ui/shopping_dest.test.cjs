'use strict';
// Where the shopping lists go (docs/SHOPPING_LISTS.md section 6, docs/SHOPPING_API.md
// "Destinations"): Settings → Shopping lists → "Where lists go" (views/settings/shopping.js and
// shopping-destination.js) and what list users see of it in the "Send" menu (shopping-list.js,
// shopping-sync.js). The stub is lib/stub-shopping-dest.cjs over the settings of stub-setup.cjs.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
after(closeBrowser);

const ACCOUNTS = [{ name: 'admin', password: 'adminpass', role: 'admin' }, { name: 'Uma', password: 'umapass12', role: 'user' }];
const LISTS = { lists: [
  { id: 'groceries', name: 'Groceries', is_default: true, items: [{ name: 'milk', amount_text: '1 l' }] },
  { id: 'costco', name: 'Costco run', items: [] },
  { id: 'hardware', name: 'Hardware', items: [] },
] };
const HA = { type: 'home_assistant', url: 'http://homeassistant.local:8123' };
const CALDAV = { type: 'caldav', url: 'https://cloud.example.org/remote.php/dav', user: 'simmer' };
const WEBHOOK = { type: 'webhook', url: 'https://automation.example.org/webhook/simmer' };
const MAPPED = [{ list_id: 'groceries', remote_list: 'todo.groceries', remote_name: 'Groceries' }];

/** An administrator on Settings → Shopping lists, with the lists on and this destination. */
const asAdmin = (dest = {}, more = {}) => ({
  login: 'admin', hash: '#/settings/shopping', allowHttp: more.allowHttp || [],
  ...(more.viewport ? { viewport: more.viewport } : {}), ...(more.colorScheme ? { colorScheme: more.colorScheme } : {}),
  stub: { accounts: ACCOUNTS, shopping: { enabled: true }, shoppingSeed: LISTS, shoppingDest: dest, ...(more.stub || {}) },
});
const section = (page) => page.getByRole('region', { name: 'Shopping lists', exact: true });
const where = (page) => page.getByRole('region', { name: 'Where lists go' });
const table = (page) => page.getByRole('region', { name: 'Which list goes where' });
const ready = (page) => where(page).locator('.dest-fields').waitFor();
const card = (page, name) => where(page).getByRole('radio', { name, exact: true });
const save = (page) => section(page).getByRole('button', { name: 'Save', exact: true });
const puts = (stub) => stub.requests('PUT', '/api/settings');
const row = (page, id) => table(page).locator(`tr[data-list-id="${id}"]`);
const testResult = (page) => where(page).locator('.dest-test-result .banner');

// ---- the types and their fields --------------------------------------------------------------

test('types: one card per type the server offers, with what each can do; Simmer only asks for nothing', () =>
  withPage(asAdmin(), async ({ page, stub }) => {
    await ready(page);
    const names = await where(page).locator('.dest-type .dest-type-name').allTextContents();
    assert.deepEqual(names, ['Simmer only', 'Webhook', 'Home Assistant', 'CalDAV tasks']);
    assert.ok(await card(page, 'Simmer only').isChecked(), 'the default is Simmer only');
    assert.match(await where(page).locator('.dest-none').textContent(), /stay in Simmer only/);
    assert.equal(await where(page).getByRole('button', { name: 'Test connection' }).count(), 0);
    const tags = async (type) => where(page).locator(`.dest-type[data-type="${type}"] .dest-tag`).allTextContents();
    assert.deepEqual(await tags('home_assistant'), ['Two-way', 'Notes', 'Live updates']);
    assert.deepEqual(await tags('caldav'), ['Two-way', 'Makes lists', 'Aisles as categories', 'Notes']);
    assert.deepEqual(await tags('webhook'), ['Sends only']);
    // no table while nothing is saved
    assert.equal(await table(page).count(), 0);
    assert.equal(stub.requests('GET', '/api/shopping/destination').length, 1);
  }));

test('types: Home Assistant asks for an address and a token; two-way, polling, what an item carries', () =>
  withPage(asAdmin(), async ({ page }) => {
    await ready(page);
    await card(page, 'Home Assistant').check();
    const w = where(page);
    const url = w.getByRole('textbox', { name: 'Home Assistant address' });
    assert.equal(await url.getAttribute('placeholder'), 'http://homeassistant.local:8123');
    assert.equal(await w.getByLabel('Long-lived access token', { exact: true }).getAttribute('type'), 'password');
    assert.equal(await w.getByRole('textbox', { name: 'User name' }).count(), 0, 'no user for Home Assistant');
    assert.match(await w.locator('[data-setting="shopping.destination.poll_interval_secs"]').textContent(), /also tells Simmer about a change at once/);
    assert.equal(await w.getByRole('radio', { name: 'Two-way' }).count(), 1);
    assert.equal(await w.getByRole('radio', { name: 'Send only' }).count(), 1);
    assert.equal(await w.getByRole('checkbox', { name: 'The aisle in front of the title (“Produce: 2 lemons”)' }).count(), 1, 'no categories: the aisle can go in the title');
    assert.equal(await w.getByRole('checkbox', { name: 'The recipes and notes in the description' }).count(), 1);
    assert.match(await w.locator('[data-setting="shopping.destination.keep_ticked_for_a_day"]').textContent(), /Only in Home Assistant\. Simmer’s own list keeps them/);
    assert.equal(await w.getByRole('combobox', { name: 'A new list made in Simmer' }).count(), 0, 'Home Assistant cannot make lists');
  }));

test('types: CalDAV asks for a server address, a user and a password, with hints for the servers; aisles go as categories', () =>
  withPage(asAdmin(), async ({ page }) => {
    await ready(page);
    await card(page, 'CalDAV tasks').check();
    const w = where(page);
    const urlField = w.locator('[data-setting="shopping.destination.url"]');
    assert.equal(await w.getByRole('textbox', { name: 'Server or calendar address' }).count(), 1);
    const hint = await urlField.locator('.hint').textContent();
    for (const s of ['Nextcloud', 'Radicale', 'Baïkal']) assert.match(hint, new RegExp(s));
    assert.doesNotMatch(hint, /iCloud/);
    assert.equal(await w.getByRole('textbox', { name: 'User name' }).count(), 1);
    assert.equal(await w.getByLabel('Password or app password', { exact: true }).count(), 1);
    assert.match(await w.locator('.dest-carries').textContent(), /The aisle as a category/);
    assert.equal(await w.getByRole('checkbox', { name: /aisle in front of the title/ }).count(), 0);
    assert.equal(await w.getByRole('combobox', { name: 'A new list made in Simmer' }).count(), 1, 'CalDAV can make lists');
    assert.match(await w.locator('[data-setting="shopping.destination.poll_interval_secs"]').textContent(), /How often Simmer asks CalDAV tasks/);
  }));

test('types: a webhook asks for the address and a signing secret; it only sends, so no direction or polling', () =>
  withPage(asAdmin(), async ({ page }) => {
    await ready(page);
    await card(page, 'Webhook').check();
    const w = where(page);
    assert.equal(await w.getByRole('textbox', { name: 'Address that receives the list' }).count(), 1);
    assert.match(await w.locator('.dest-secret').textContent(), /Signing secret.*Without a secret nothing is sent/s);
    assert.equal(await w.getByRole('radio', { name: 'Two-way' }).count(), 0);
    assert.match(await w.locator('.dest-oneway').textContent(), /only receives/);
    assert.equal(await w.locator('[data-setting="shopping.destination.poll_interval_secs"]').count(), 0);
    assert.equal(await w.locator('.dest-carries').count(), 0);
    assert.equal(await w.getByRole('combobox', { name: 'A new list made in Simmer' }).count(), 1);
  }));

test('types: a type the page does not know is offered by the server\'s title with general fields', () =>
  withPage(asAdmin({ types: ['webhook', { name: 'grocy', title: 'Grocy' }] }), async ({ page, stub }) => {
    await ready(page);
    assert.deepEqual(await where(page).locator('.dest-type .dest-type-name').allTextContents(), ['Simmer only', 'Webhook', 'Grocy']);
    await card(page, 'Grocy').check();
    const w = where(page);
    assert.equal(await w.locator('.dest-fields-title').textContent(), 'Grocy');
    for (const name of ['Address', 'User name']) assert.equal(await w.getByRole('textbox', { name, exact: true }).count(), 1);
    assert.equal(await w.getByLabel('Secret', { exact: true }).count(), 1);
    // its tags come once the server says what it can do
    assert.equal(await w.locator('.dest-type[data-type="grocy"] .dest-tag').count(), 0);
    await w.getByRole('textbox', { name: 'Address', exact: true }).fill('https://grocy.example.org');
    await w.getByLabel('Secret', { exact: true }).fill('key');
    await w.getByRole('button', { name: 'Test connection' }).click();
    await testResult(page).waitFor();
    assert.deepEqual(await w.locator('.dest-type[data-type="grocy"] .dest-tag').allTextContents(), ['Two-way', 'Makes lists']);
    assert.equal((await waitForRequests(stub, 'POST', '/api/shopping/destination/test'))[0].body.type, 'grocy');
  }));

// ---- the secret ---------------------------------------------------------------------------------

test('secret: a saved one is never shown; Replace types a new one, which is sent once and then forgotten', () =>
  withPage(asAdmin({ settings: HA, secret: true }), async ({ page, stub }) => {
    await ready(page);
    const w = where(page);
    assert.match(await w.locator('.dest-secret').textContent(), /Saved\. It is not shown\./);
    assert.equal(await w.locator('.dest-secret input').count(), 0, 'no field holds the saved value');
    assert.match(await w.locator('.dest-secret').textContent(), /SIMMER_SHOPPING_DESTINATION_SECRET_FILE/);
    await w.getByRole('button', { name: 'Replace' }).click();
    const box = w.getByLabel('Long-lived access token', { exact: true });
    assert.ok(await box.evaluate((n) => n === document.activeElement), 'the focus goes to the new field');
    assert.equal(await box.inputValue(), '');
    // changed the mind: the saved one stays, and nothing would be sent
    await w.getByRole('button', { name: 'Keep the saved one' }).click();
    assert.ok(await w.getByRole('button', { name: 'Replace' }).evaluate((n) => n === document.activeElement));
    await w.getByRole('button', { name: 'Replace' }).click();
    await box.fill('new-token-123');
    await w.getByRole('button', { name: 'Show Long-lived access token' }).click();
    assert.equal(await box.getAttribute('type'), 'text');
    await save(page).click();
    await section(page).locator('.cfg-saved').waitFor();
    assert.deepEqual(puts(stub)[0].body.secrets, { 'shopping.destination.secret': 'new-token-123' });
    assert.deepEqual(puts(stub)[0].body.set, {});
    // after the save the field is gone again, and the page holds no copy of it
    await ready(page);
    assert.match(await where(page).locator('.dest-secret').textContent(), /Saved\. It is not shown\./);
    assert.equal(await page.evaluate(() => document.body.innerHTML.includes('new-token-123')), false);
  }));

test('secret: given by a variable it is fixed: no field, no Replace, the variable named', () =>
  withPage(asAdmin({ settings: HA, secretFixed: true }), async ({ page }) => {
    await ready(page);
    const f = where(page).locator('.dest-secret');
    assert.equal(await f.getAttribute('data-fixed'), 'true');
    assert.match(await f.textContent(), /Set by a variable/);
    assert.match(await f.textContent(), /SIMMER_SHOPPING_DESTINATION_SECRET_FILE/);
    assert.equal(await f.locator('input').count(), 0);
    assert.equal(await where(page).getByRole('button', { name: 'Replace' }).count(), 0);
  }));

test('secret: nothing saved yet: a field to type it into', () =>
  withPage(asAdmin({ settings: HA }), async ({ page }) => {
    await ready(page);
    assert.match(await where(page).locator('.dest-secret').textContent(), /Nothing is saved yet\./);
    assert.equal(await where(page).getByRole('button', { name: 'Keep the saved one' }).count(), 0);
  }));

// ---- Test connection ----------------------------------------------------------------------------

test('test connection: the values as typed are tried before saving; the product, the version and what was found', () =>
  withPage(asAdmin(), async ({ page, stub }) => {
    await ready(page);
    await card(page, 'Home Assistant').check();
    const w = where(page);
    // no address: said next to the field, nothing sent
    await w.getByRole('button', { name: 'Test connection' }).click();
    assert.match(await w.locator('[data-setting="shopping.destination.url"] .field-error').textContent(), /Enter the home assistant address first/);
    assert.equal(stub.requests('POST', '/api/shopping/destination/test').length, 0);
    await w.getByRole('textbox', { name: 'Home Assistant address' }).fill('http://homeassistant.local:8123');
    await w.getByLabel('Long-lived access token', { exact: true }).fill('tok');
    await w.getByRole('button', { name: 'Test connection' }).click();
    await testResult(page).waitFor();
    assert.match(await testResult(page).textContent(), /Connected to Home Assistant 2026\.12\.1/);
    assert.match(await testResult(page).textContent(), /4 lists/);
    assert.deepEqual((await waitForRequests(stub, 'POST', '/api/shopping/destination/test'))[0].body,
      { type: 'home_assistant', url: 'http://homeassistant.local:8123', user: '', tls_ca: '', secret: 'tok' });
    assert.equal(puts(stub).length, 0, 'nothing was saved');
  }));

const FAILURES = [
  ['unreachable', 'http://unreachable.example.org', /No answer from that address.*no answer in 20 seconds/s],
  ['refused', 'http://refused.example.org', /The connection was refused.*answered 401/s],
  ['remote', 'http://broken.example.org', /The other app had a problem.*500/s],
  ['unsupported', 'http://unsupported.example.org', /This type cannot do that/],
];
for (const [kind, url, re] of FAILURES) {
  test(`test connection: a failure of kind ${kind} in plain words, with what the server said`, () =>
    // an address that cannot be reached also fails the lists there: 503 for the table
    withPage(asAdmin({ settings: { ...HA, url }, secret: true }, { allowHttp: [503] }), async ({ page }) => {
      await ready(page);
      await where(page).getByRole('button', { name: 'Test connection' }).click();
      await testResult(page).waitFor();
      assert.match(await testResult(page).textContent(), re);
      assert.equal(await testResult(page).getAttribute('role'), 'alert');
    }));
}

test('test connection: a new address is not tried with the saved secret (kind settings), and a refusal of the request is shown', () =>
  withPage(asAdmin({ settings: HA, secret: true }, { allowHttp: [400] }), async ({ page, stub }) => {
    await ready(page);
    const w = where(page);
    await w.getByRole('textbox', { name: 'Home Assistant address' }).fill('http://other.example.org:8123');
    await w.getByRole('button', { name: 'Test connection' }).click();
    await testResult(page).waitFor();
    assert.match(await testResult(page).textContent(), /Something is missing.*enter the secret/is);
    assert.equal((await waitForRequests(stub, 'POST', '/api/shopping/destination/test'))[0].body.secret, undefined);
    await w.getByRole('textbox', { name: 'Home Assistant address' }).fill('ftp://x.example.org');
    await w.getByRole('button', { name: 'Test connection' }).click();
    await testResult(page).filter({ hasText: 'could not be run' }).waitFor();
    assert.match(await testResult(page).textContent(), /must start with https:\/\/ or http:\/\//);
  }));

// ---- saving -------------------------------------------------------------------------------------

test('save: the type and its fields go through PUT /api/settings; the table appears for the saved destination', () =>
  withPage(asAdmin(), async ({ page, stub }) => {
    await ready(page);
    await card(page, 'CalDAV tasks').check();
    const w = where(page);
    // an address is needed: said next to the field, nothing sent
    await save(page).click();
    assert.match(await w.locator('[data-setting="shopping.destination.url"] .field-error').textContent(), /Enter the server or calendar address, or choose “Simmer only”/);
    assert.equal(puts(stub).length, 0);
    await w.getByRole('textbox', { name: 'Server or calendar address' }).fill(CALDAV.url);
    await w.getByRole('textbox', { name: 'User name' }).fill('simmer');
    await w.getByLabel('Password or app password', { exact: true }).fill('app-pass');
    await w.getByRole('radio', { name: 'Send, and take ticks back' }).check();
    await w.getByRole('combobox', { name: 'Check for changes there' }).selectOption('300');
    await w.getByRole('combobox', { name: 'A new list made in Simmer' }).selectOption('create');
    await save(page).click();
    await section(page).locator('.cfg-saved').waitFor();
    const body = puts(stub)[0].body;
    assert.deepEqual(body.set, { 'shopping.destination.type': 'caldav', 'shopping.destination.url': CALDAV.url, 'shopping.destination.user': 'simmer', 'shopping.destination.direction': 'send_and_ticks', 'shopping.destination.poll_interval_secs': 300, 'shopping.destination.new_lists': 'create' });
    assert.deepEqual(body.secrets, { 'shopping.destination.secret': 'app-pass' });
    await table(page).locator('.dest-table').waitFor();
    assert.match(await table(page).locator('.dest-explainer').textContent(), /send, and take ticks back.*Deleted\s*Made again/is);
    assert.match(await table(page).locator('.dest-explainer').textContent(), /every 5 minutes/);
  }));

test('save: switching from CalDAV to Simmer only and back keeps what was typed per type', () =>
  withPage(asAdmin({ settings: CALDAV, secret: true }), async ({ page }) => {
    await ready(page);
    const w = where(page);
    await card(page, 'Home Assistant').check();
    assert.equal(await w.getByRole('textbox', { name: 'Home Assistant address' }).inputValue(), '');
    await w.getByRole('textbox', { name: 'Home Assistant address' }).fill('http://homeassistant.local:8123');
    await card(page, 'CalDAV tasks').check();
    assert.equal(await w.getByRole('textbox', { name: 'Server or calendar address' }).inputValue(), CALDAV.url);
    assert.equal(await w.getByRole('textbox', { name: 'User name' }).inputValue(), 'simmer');
    await card(page, 'Home Assistant').check();
    assert.equal(await w.getByRole('textbox', { name: 'Home Assistant address' }).inputValue(), 'http://homeassistant.local:8123');
  }));

test('save: another type, address or user drops the mappings: said beside the fields and asked before saving', () =>
  withPage(asAdmin({ settings: HA, secret: true, mappings: MAPPED }), async ({ page, stub }) => {
    await ready(page);
    await table(page).locator('.dest-table').waitFor();
    const w = where(page);
    assert.equal(await w.locator('.dest-drop-note .banner').count(), 0);
    await w.getByRole('textbox', { name: 'Home Assistant address' }).fill('http://ha2.example.org:8123');
    assert.match(await w.locator('.dest-drop-note').textContent(), /1 list is kept in sync with Home Assistant now/);
    assert.match(await table(page).locator('.dest-map-stale').textContent(), /for the destination that is saved: Home Assistant/);
    await save(page).click();
    const ask = page.getByRole('dialog', { name: 'Stop syncing these lists?' });
    assert.match(await ask.textContent(), /“Groceries”.*The items there stay as they are/s);
    await ask.getByRole('button', { name: 'Keep editing' }).click();
    assert.equal(puts(stub).length, 0, 'not saved');
    await save(page).click();
    await page.getByRole('dialog', { name: 'Stop syncing these lists?' }).getByRole('button', { name: 'Save and stop syncing' }).click();
    await section(page).locator('.cfg-saved').waitFor();
    assert.deepEqual(puts(stub)[0].body.set, { 'shopping.destination.url': 'http://ha2.example.org:8123' });
    await table(page).locator('.dest-table').waitFor();
    assert.equal(await row(page, 'groceries').getAttribute('data-status'), 'none', 'the mapping was dropped');
    assert.equal(stub.destState().mappings.size, 0);
  }));

test('save: a change that keeps the destination (the direction) is not asked about', () =>
  withPage(asAdmin({ settings: HA, secret: true, mappings: MAPPED }), async ({ page, stub }) => {
    await ready(page);
    await where(page).getByRole('radio', { name: 'Send only' }).check();
    await save(page).click();
    await section(page).locator('.cfg-saved').waitFor();
    assert.deepEqual(puts(stub)[0].body.set, { 'shopping.destination.direction': 'send_only' });
    assert.equal(stub.destState().mappings.size, 1);
  }));

// ---- the mapping --------------------------------------------------------------------------------

test('mapping: a list is linked to a list there; taken and read-only ones cannot be picked; stop syncing asks and keeps the items there', () =>
  withPage(asAdmin({ settings: HA, secret: true, mappings: MAPPED }), async ({ page, stub }) => {
    await table(page).locator('.dest-table').waitFor();
    const pick = table(page).getByRole('combobox', { name: 'List in Home Assistant for “Costco run”' });
    const opts = await pick.locator('option').evaluateAll((os) => os.map((o) => [o.textContent, o.disabled]));
    assert.deepEqual(opts, [
      ['Not synced', false],
      ['Groceries · todo.groceries (used by “Groceries”)', true],
      ['Costco · todo.costco', false],
      ['Chores · todo.chores', false],
      ['Calendar tasks · todo.calendar_tasks (read only)', true],
    ]);
    assert.equal(await pick.locator('option', { hasText: 'Make' }).count(), 0, 'Home Assistant cannot make lists');
    await pick.selectOption('list:todo.costco');
    await row(page, 'costco').getByRole('button', { name: 'Link for “Costco run”' }).click();
    await page.locator('#toasts .toast', { hasText: '“Costco run” is kept in sync with Costco now.' }).waitFor();
    assert.deepEqual((await waitForRequests(stub, 'PUT', '/api/shopping/lists/costco/destination'))[0].body, { remote_list: 'todo.costco' });
    await row(page, 'costco').locator('.shop-sync').waitFor();
    assert.equal(await row(page, 'costco').getAttribute('data-status'), 'pending');
    assert.ok(await table(page).getByRole('combobox', { name: 'List in Home Assistant for “Costco run”' }).evaluate((n) => n === document.activeElement), 'the focus stays on the picker');

    await row(page, 'groceries').getByRole('button', { name: 'Stop syncing “Groceries”' }).click();
    const ask = page.getByRole('dialog', { name: 'Stop syncing “Groceries”?' });
    assert.match(await ask.textContent(), /The items there stay as they are/);
    await ask.getByRole('button', { name: 'Stop syncing' }).click();
    await waitForRequests(stub, 'DELETE', '/api/shopping/lists/groceries/destination');
    await page.locator('#toasts .toast', { hasText: '“Groceries” is no longer synced' }).waitFor();
    assert.ok(!stub.destState().mappings.has('groceries'));
  }));

test('mapping: CalDAV makes a list there; another list there replaces the old one after asking', () =>
  withPage(asAdmin({ settings: CALDAV, secret: true, mappings: [{ list_id: 'groceries', remote_list: '/dav/calendars/simmer/groceries/', remote_name: 'Groceries' }] }), async ({ page, stub }) => {
    await table(page).locator('.dest-table').waitFor();
    const pick = table(page).getByRole('combobox', { name: 'List in CalDAV tasks for “Hardware”' });
    await pick.selectOption('create');
    await row(page, 'hardware').getByRole('button', { name: 'Make it for “Hardware”' }).click();
    await page.locator('#toasts .toast', { hasText: '“Hardware” is kept in sync with Hardware now.' }).waitFor();
    assert.deepEqual((await waitForRequests(stub, 'PUT', '/api/shopping/lists/hardware/destination'))[0].body, { create: true, name: 'Hardware' });
    // groceries goes to another list there
    const g = table(page).getByRole('combobox', { name: 'List in CalDAV tasks for “Groceries”' });
    await g.selectOption('list:/dav/calendars/simmer/hardware/');
    await row(page, 'groceries').getByRole('button', { name: 'Use this list for “Groceries”' }).click();
    await page.getByRole('dialog', { name: 'Use another list for “Groceries”?' }).getByRole('button', { name: 'Use the other list' }).click();
    await waitForRequests(stub, 'PUT', '/api/shopping/lists/groceries/destination');
    await waitForRequests(stub, 'DELETE', '/api/shopping/lists/groceries/destination');
    await page.locator('#toasts .toast', { hasText: '“Groceries” is kept in sync with Hardware store now.' }).waitFor();
    assert.equal(stub.destState().mappings.get('groceries').remote_list, '/dav/calendars/simmer/hardware/');
  }));

test('mapping: a list there taken meanwhile (409) is said, and the table shows what is true now', () =>
  withPage(asAdmin({ settings: HA, secret: true }, { allowHttp: [409] }), async ({ page, stub }) => {
    await table(page).locator('.dest-table').waitFor();
    await table(page).getByRole('combobox', { name: 'List in Home Assistant for “Costco run”' }).selectOption('list:todo.costco');
    // another administrator links it first
    stub.destState().mappings.set('hardware', { list_id: 'hardware', remote_list: 'todo.costco', remote_name: 'Costco', status: 'ok', last_push_at: null, last_pull_at: null, last_error: null, retry_at: null });
    await row(page, 'costco').getByRole('button', { name: 'Link for “Costco run”' }).click();
    const b = table(page).locator('.dest-map-msg .banner');
    await b.waitFor();
    assert.match(await b.textContent(), /Already taken.*kept in step with another Simmer list/s);
    await row(page, 'hardware').locator('.shop-sync').waitFor();
  }));

test('mapping: a webhook has no lists: an on/off switch per list', () =>
  withPage(asAdmin({ settings: WEBHOOK, secret: true }), async ({ page, stub }) => {
    await table(page).locator('.dest-table').waitFor();
    assert.equal(stub.requests('GET', '/api/shopping/destination/lists').length, 0, 'no lists to read');
    const sw = table(page).getByRole('switch', { name: 'Send “Costco run” to the webhook' });
    assert.equal(await sw.isChecked(), false);
    await sw.check();
    await page.locator('#toasts .toast', { hasText: '“Costco run” is sent to the webhook now.' }).waitFor();
    assert.deepEqual((await waitForRequests(stub, 'PUT', '/api/shopping/lists/costco/destination'))[0].body, {});
    await table(page).getByRole('switch', { name: 'Send “Costco run” to the webhook' }).uncheck();
    await waitForRequests(stub, 'DELETE', '/api/shopping/lists/costco/destination');
    assert.match(await table(page).locator('.dest-explainer').textContent(), /sends the whole list.*Nothing comes back/s);
  }));

test('mapping: each row shows its status, when it last sent and read, the error and the next try; Sync now', () => {
  const soon = new Date(Date.now() + 90 * 1000).toISOString();
  const ago = new Date(Date.now() - 4 * 60 * 1000).toISOString();
  return withPage(asAdmin({ settings: HA, secret: true, mappings: [
    { list_id: 'groceries', remote_list: 'todo.groceries', remote_name: 'Groceries', status: 'ok', last_push_at: ago, last_pull_at: ago },
    { list_id: 'costco', remote_list: 'todo.costco', remote_name: 'Costco', status: 'error', last_error: 'Home Assistant answered 401: the token is not valid', retry_at: soon },
    { list_id: 'hardware', remote_list: 'todo.chores', remote_name: 'Chores', status: 'pending', last_push_at: null },
  ] }), async ({ page, stub }) => {
    await table(page).locator('.dest-table').waitFor();
    const g = await row(page, 'groceries').locator('.dest-status').textContent();
    assert.match(g, /In sync/); assert.match(g, /Sent 4 min ago/); assert.match(g, /Read 4 min ago/);
    const c = await row(page, 'costco').locator('.dest-status').textContent();
    assert.match(c, /Sync failed/); assert.match(c, /the token is not valid/); assert.match(c, /Next try in (1|2) min/);
    assert.match(await row(page, 'hardware').locator('.dest-status').textContent(), /Waiting to sync/);
    // the full time is there on hover
    assert.ok(await row(page, 'groceries').locator('time').first().getAttribute('title'));
    await row(page, 'costco').getByRole('button', { name: 'Sync “Costco run” now' }).click();
    await page.locator('#toasts .toast', { hasText: 'Synced.' }).waitFor();
    assert.equal((await waitForRequests(stub, 'POST', '/api/shopping/lists/costco/sync'))[0].query.wait, '10');
    await page.waitForFunction(() => document.querySelector('tr[data-list-id="costco"]')?.dataset.status === 'ok');
    assert.ok(await row(page, 'costco').getByRole('button', { name: 'Sync “Costco run” now' }).evaluate((n) => n === document.activeElement));
  });
});

test('mapping: a sync that runs out of time says it goes on', () =>
  withPage(asAdmin({ settings: HA, secret: true, mappings: MAPPED, syncDone: false }), async ({ page }) => {
    await table(page).locator('.dest-table').waitFor();
    await row(page, 'groceries').getByRole('button', { name: 'Sync “Groceries” now' }).click();
    await page.locator('#toasts .toast', { hasText: 'Still syncing.' }).waitFor();
  }));

// ---- who sees it --------------------------------------------------------------------------------

test('access: with the lists switched off, one sentence and no destination', () =>
  withPage({ login: 'admin', hash: '#/settings/shopping', stub: { accounts: ACCOUNTS } }, async ({ page, stub }) => {
    await section(page).locator('.cfg-form').waitFor();
    assert.match(await where(page).textContent(), /Switch the shopping lists on and save/);
    assert.equal(await where(page).locator('.dest-type').count(), 0);
    assert.equal(stub.requests('GET', '/api/shopping/destination').length, 0);
  }));

test('access: switching the lists off in the form hides the destination until saved', () =>
  withPage(asAdmin({ settings: HA, secret: true, mappings: MAPPED }), async ({ page }) => {
    await table(page).locator('.dest-table').waitFor();
    await section(page).getByRole('checkbox', { name: 'Shopping lists', exact: true }).uncheck();
    assert.ok(await where(page).locator('.dest-off').isVisible());
    assert.equal(await where(page).locator('.dest-body').isVisible(), false);
    assert.equal(await table(page).isVisible(), false);
  }));

test('access: a user who may open Settings (access.admin = user) is not shown the section, and the page asks nothing about destinations', () =>
  withPage({ login: 'Uma', hash: '#/settings', allowHttp: [403], stub: { accounts: ACCOUNTS, shopping: { enabled: true }, access: { levels: { admin: 'user' } } } }, async ({ page, stub }) => {
    const menu = page.getByRole('navigation', { name: 'Settings sections' });
    await menu.getByRole('link', { name: 'People' }).waitFor();
    assert.equal(await menu.getByRole('link', { name: 'Shopping lists' }).count(), 0);
    assert.equal(stub.requests('GET', '/api/shopping/destination').length, 0);
  }));

test('access: the destination endpoints are for administrators', () =>
  withPage({ login: 'Uma', hash: '#/', allowHttp: [403], stub: { accounts: ACCOUNTS, shopping: { enabled: true }, shoppingSeed: LISTS, shoppingDest: { settings: HA, secret: true, mappings: MAPPED } } }, async ({ page }) => {
    const status = (path, method = 'GET') => page.evaluate(([p, m]) => fetch(p, { method: m }).then((x) => x.status), [path, method]);
    assert.equal(await status('/api/shopping/destination'), 403);
    assert.equal(await status('/api/shopping/destination/lists'), 403);
  }));

// ---- the list page's Send menu ------------------------------------------------------------------

const listPage = (who, dest, more = {}) => ({
  login: who, hash: '#/shopping',
  stub: { shopping: { enabled: true }, shoppingSeed: LISTS, shoppingDest: dest, ...more },
});

test('send menu: a user sees the destination, its status and Sync now, and nothing to set up', () =>
  withPage(listPage('alice', { settings: HA, secret: true, mappings: [{ ...MAPPED[0], status: 'error', last_error: 'Home Assistant answered 401: the token is not valid', retry_at: new Date(Date.now() + 30000).toISOString() }] }), async ({ page, stub }) => {
    await page.locator('.shop-line').first().waitFor();
    assert.equal(await page.locator('.shop-lead .shop-sync').textContent(), 'Sync failed');
    await page.getByRole('button', { name: 'Send' }).click();
    const m = page.getByRole('menu', { name: 'Send' });
    const t = await m.locator('.shop-dest').textContent();
    assert.match(t, /Kept in sync with Groceries \(Home Assistant\)/);
    assert.match(t, /the token is not valid/);
    assert.match(t, /Next try in \d+ s/);
    assert.equal(await m.getByRole('menuitem', { name: 'Set up in Settings' }).count(), 0);
    await m.getByRole('menuitem', { name: 'Sync now' }).click();
    await page.locator('#toasts .toast', { hasText: 'Synced.' }).waitFor();
    await waitForRequests(stub, 'POST', '/api/shopping/lists/groceries/sync');
    assert.equal(await page.locator('.shop-lead .shop-sync').textContent(), 'In sync');
    assert.ok(await page.getByRole('button', { name: 'Send' }).evaluate((n) => n === document.activeElement), 'the focus goes back to Send');
  }));

test('send menu: without shopping_write no Sync now; an administrator gets "Set up in Settings"', async () => {
  await withPage(listPage('alice', { settings: HA, secret: true, mappings: MAPPED }, { access: { levels: { shopping_write: 'admin' } } }), async ({ page }) => {
    await page.locator('.shop-line').first().waitFor();
    await page.getByRole('button', { name: 'Send' }).click();
    const m = page.getByRole('menu', { name: 'Send' });
    await m.locator('.shop-dest').waitFor();
    assert.equal(await m.getByRole('menuitem', { name: 'Sync now' }).count(), 0);
  });
  await withPage(listPage('alice', { settings: HA, secret: true, mappings: MAPPED }, { admins: ['alice'] }), async ({ page }) => {
    await page.locator('.shop-line').first().waitFor();
    await page.getByRole('button', { name: 'Send' }).click();
    await page.getByRole('menu', { name: 'Send' }).getByRole('menuitem', { name: 'Set up in Settings' }).click();
    await where(page).locator('.dest-fields').waitFor();
    assert.equal(await page.evaluate(() => location.hash), '#/settings/shopping');
  });
});

test('send menu: a destination that is set but not used for this list shows nothing about destinations', () =>
  withPage(listPage('alice', { settings: HA, secret: true }, { admins: ['alice'] }), async ({ page }) => {
    await page.locator('.shop-line').first().waitFor();
    assert.equal(await page.locator('.shop-sync').count(), 0);
    await page.getByRole('button', { name: 'Send' }).click();
    const m = page.getByRole('menu', { name: 'Send' });
    await m.getByRole('menuitem', { name: 'Copy as text' }).waitFor();
    assert.equal(await m.locator('.shop-dest').count(), 0);
    assert.equal(await m.getByRole('menuitem', { name: 'Sync now' }).count(), 0);
  }));

// ---- small screens ------------------------------------------------------------------------------

for (const width of [320, 390]) {
  test(`small screens: the section and the table at ${width}px have no sideways scrolling`, () =>
    withPage(asAdmin({ settings: CALDAV, secret: true, mappings: [{ list_id: 'groceries', remote_list: '/dav/calendars/simmer/groceries/', remote_name: 'Groceries', status: 'error', last_error: 'CalDAV answered 503 Service Unavailable', retry_at: new Date(Date.now() + 60000).toISOString() }] }, { viewport: { width, height: 800 } }), async ({ page }) => {
      await table(page).locator('.dest-table').waitFor();
      await where(page).getByRole('button', { name: 'Test connection' }).click();
      await testResult(page).waitFor();
      const sw = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      assert.equal(sw, 0, `scrolls sideways by ${sw}px`);
    }));
}
