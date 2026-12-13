'use strict';
// The settings page (views/settings.js): the shell (the menu, one section per address, leaving a
// section with edits that are not saved, the phone layout), People (the local accounts,
// docs/LOGIN.md) and "Change password" for the logged-in person (views/password.js). The Backup
// section and Import are in backup.test.cjs, the server's own settings in settings_admin.test.cjs.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
after(closeBrowser);

const PHONE = { width: 360, height: 740 };
// `admin` is the fallback administrator; bo is a second administrator; Uma is a user
const ACCOUNTS = [{ name: 'admin', password: 'adminpass', role: 'admin' }, { name: 'Uma', password: 'umapass12', role: 'user' }, { name: 'bo', password: 'bopass123', role: 'admin' }];
const AS_BO = { login: 'bo', hash: '#/settings', stub: { accounts: ACCOUNTS } };
// alice is a directory (LDAP) user who is an administrator
const AS_ALICE = { login: 'alice', hash: '#/settings', stub: { admins: ['alice'], accounts: ACCOUNTS } };

// the menu an administrator sees, by group; the server's own settings are in settings_admin.test.cjs
const MENU = [
  ['People & access', ['People', 'Who may do what', 'Logging in']],
  ['AI', ['AI features', 'AI assistants']],
  ['Shopping', ['Shopping lists']],
  ['Server', ['Reaching it', 'Database & store', 'Backup', 'Recently deleted', 'Video import tools', 'Logs', 'Other settings']],
];
// id in the address, name in the menu, heading of the section
const SECTIONS = [
  ['people', 'People', 'People'], ['access', 'Who may do what', 'Who may do what'], ['login', 'Logging in', 'Logging in'],
  ['ai', 'AI features', 'AI features'], ['mcp', 'AI assistants', 'AI assistants (MCP)'], ['shopping', 'Shopping lists', 'Shopping lists'],
  ['reach', 'Reaching it', 'How this server is reached'], ['storage', 'Database & store', 'Database and recipe store'],
  ['backup', 'Backup', 'Backup'], ['deleted', 'Recently deleted', 'Recently deleted recipes'], ['video-tools', 'Video import tools', 'Video import tools'], ['logs', 'Logs', 'Server logs'], ['other', 'Other settings', 'Other settings'],
];

const people = (page) => page.getByRole('region', { name: 'People' });
const row = (page, name) => people(page).locator(`.people-row[data-account="${name.toLowerCase()}"]`);
const toastText = (page) => page.locator('#toasts .toast .toast-msg').last().textContent();
const menuButton = (page) => page.locator('#account .menu-button');
async function ready(page) { await people(page).getByRole('list', { name: 'Accounts' }).waitFor(); }
async function openMenu(page) { await menuButton(page).click(); await page.getByRole('menu', { name: 'Menu' }).waitFor(); }
/** A text or password field by its exact label (a Show button names the field too). */
const box = (scope, name) => scope.getByRole('textbox', { name, exact: true });
const describedBy = (loc) => loc.evaluate((t) => (t.getAttribute('aria-describedby') || '').split(' ').filter(Boolean).map((id) => document.getElementById(id).textContent).join(' '));

const nav = (page) => page.getByRole('navigation', { name: 'Settings sections' });
const item = (page, name) => nav(page).getByRole('link', { name, exact: true });
const hash = (page) => page.evaluate(() => location.hash);
const goTo = (page, h) => page.evaluate((x) => { location.hash = x; }, h);
const atHash = (page, h) => page.waitForFunction((x) => location.hash === x, h);
/** The sections on the page (one at most) and the menu item that is marked as the current one. */
const shown = (page) => page.locator('.settings-page .set-section > h2').allTextContents();
const currentItem = (page) => nav(page).locator('[aria-current="page"]').allTextContents();
/** Wait until `title` is the section that is open and has the focus on its heading. */
async function opened(page, title) {
  await page.waitForFunction((t) => { const h = document.querySelector('.settings-page .set-section > h2'); return h && h.textContent === t && document.activeElement === h; }, title);
}
const leaveDialog = (page) => page.getByRole('dialog', { name: 'Leave without saving?' });
const access = (page) => page.getByRole('region', { name: 'Who may do what' });
const addRecipes = (page) => access(page).getByRole('combobox', { name: 'Add recipes' });
/** Open "Who may do what" and change a setting without saving. */
async function editAccess(page) {
  await addRecipes(page).waitFor();
  await addRecipes(page).selectOption('admin');
}

// ---- the shell: the menu and one section ----------------------------------------------------------

test('settings: a menu in four groups next to one section; #/settings shows the first; nothing is announced that is not built', () =>
  withPage(AS_ALICE, async ({ page, stub }) => {
    await ready(page);
    assert.equal(await page.title(), 'Settings · Simmer');
    assert.equal(await hash(page), '#/settings', 'the address does not change with the width of the window');
    const groups = await nav(page).locator('.set-group').evaluateAll((gs) => gs.map((g) => [g.querySelector('.set-group-title').textContent, [...g.querySelectorAll('a')].map((a) => a.textContent)]));
    assert.deepEqual(groups, MENU);
    // each list is named by its group
    for (const [title] of MENU) assert.equal(await nav(page).getByRole('list', { name: title, exact: true }).count(), 1, title);
    assert.deepEqual(await shown(page), ['People'], 'one section');
    assert.deepEqual(await currentItem(page), ['People']);
    const text = await page.locator('.settings-page').textContent();
    assert.doesNotMatch(text, /coming soon|not available yet/i);
    // side by side, and the back link of the phone layout is not there
    const m = await nav(page).boundingBox();
    const c = await people(page).boundingBox();
    assert.ok(m.x + m.width <= c.x, 'the menu is left of the section');
    assert.equal(await page.locator('.set-back').isVisible(), false);
    // only the open section was loaded
    assert.equal(stub.requests('GET', '/api/accounts').length, 1);
  }));

test('settings: every section has its address, is reached from the menu, and names itself in the title; the page is not built again', () =>
  withPage(AS_ALICE, async ({ page, stub }) => {
    await ready(page);
    await page.evaluate(() => { document.querySelector('.settings-page').dataset.kept = 'yes'; });
    for (const [id, label, title] of SECTIONS.slice(1).concat([SECTIONS[0]])) {
      assert.equal(await item(page, label).getAttribute('href'), '#/settings/' + id);
      await item(page, label).click();
      await atHash(page, '#/settings/' + id);
      await opened(page, title);
      assert.deepEqual(await shown(page), [title]);
      assert.deepEqual(await currentItem(page), [label]);
      assert.equal(await page.title(), `${title} · Settings · Simmer`);
      assert.equal(await page.getByRole('region', { name: title, exact: true }).count(), 1);
    }
    assert.equal(await page.locator('.settings-page').getAttribute('data-kept'), 'yes');
    // (Video import tools and Logs ask for their own state, GET /api/settings/yt-dlp and /logs)
    const settingsGets = () => stub.requests('GET', '/api/settings').filter((r) => r.path === '/api/settings').length;
    assert.equal(settingsGets(), 1, 'the settings were asked for once, across all the sections');
    // Back and Forward go from section to section
    await page.goBack();
    await atHash(page, '#/settings/other');
    await opened(page, 'Other settings');
    assert.deepEqual(await currentItem(page), ['Other settings']);
    await page.goBack();
    await opened(page, 'Server logs');
    await page.goForward();
    await opened(page, 'Other settings');
    assert.equal(settingsGets(), 1);
  }));

for (const [id, , title] of SECTIONS) {
  test(`settings: #/settings/${id} opens "${title}" directly`, () =>
    withPage({ ...AS_ALICE, hash: '#/settings/' + id }, async ({ page }) => {
      await page.getByRole('region', { name: title, exact: true }).locator('.set-body > :not(.loading)').first().waitFor({ state: 'attached' });
      assert.deepEqual(await shown(page), [title]);
      assert.equal(await nav(page).locator('[aria-current="page"]').getAttribute('href'), '#/settings/' + id);
      assert.equal(await hash(page), '#/settings/' + id);
    }));
}

test('settings: the old ?section= address leads to the section and Back is not trapped; an unknown section leads to the first', async () => {
  await withPage({ ...AS_ALICE, hash: '#/' }, async ({ page }) => {
    await page.locator('.home, main h1').first().waitFor();
    await goTo(page, '#/settings?section=backup');
    await atHash(page, '#/settings/backup');
    await page.getByRole('region', { name: 'Backup' }).getByRole('link', { name: 'Export backup', exact: true }).waitFor();
    assert.deepEqual(await currentItem(page), ['Backup']);
    await page.goBack();
    await atHash(page, '#/');
    // inside the page too
    await goTo(page, '#/settings/people');
    await ready(page);
    await goTo(page, '#/settings?section=other');
    await atHash(page, '#/settings/other');
    await opened(page, 'Other settings');
    await page.goBack();
    await atHash(page, '#/settings/people');
  });
  await withPage({ ...AS_ALICE, hash: '#/settings/nothing-here' }, async ({ page }) => {
    await atHash(page, '#/settings/people');
    await ready(page);
    assert.deepEqual(await shown(page), ['People']);
    assert.deepEqual(await currentItem(page), ['People']);
    await goTo(page, '#/settings/backup');
    await opened(page, 'Backup');
    await goTo(page, '#/settings?section=nope');
    await atHash(page, '#/settings/people');
    await opened(page, 'People');
  });
});

test('settings: a section that fails to load says so and can be tried again; the others open all the same', () =>
  withPage({ ...AS_ALICE, hash: '#/settings/backup', allowHttp: [503] }, async ({ page, stub }) => {
    await page.getByRole('region', { name: 'Backup' }).getByRole('link', { name: 'Export backup', exact: true }).waitFor();
    assert.equal(stub.requests('GET', '/api/accounts').length, 0, 'People is not loaded before it is opened');
    stub.override('GET', '/api/accounts', 503, { error: { code: 'unavailable', message: 'database unavailable' } }, 2);
    await item(page, 'People').click();
    await people(page).locator('.banner', { hasText: 'database unavailable' }).waitFor();
    await item(page, 'Backup').click();
    await page.getByRole('region', { name: 'Backup' }).getByRole('link', { name: 'Export backup', exact: true }).waitFor();
    await item(page, 'People').click();
    await people(page).locator('.banner', { hasText: 'database unavailable' }).waitFor();
    await people(page).getByRole('button', { name: 'Try again' }).click();
    await ready(page);
  }));

test('settings: the menu stays in view while a long section scrolls', () =>
  withPage({ ...AS_ALICE, hash: '#/settings/ai', viewport: { width: 1280, height: 500 } }, async ({ page }) => {
    await page.getByRole('region', { name: 'AI features' }).locator('.cfg-form').waitFor();
    // a section much longer than the window, whatever it holds
    await page.evaluate(() => { document.querySelector('.set-section').style.minHeight = '3000px'; window.scrollTo(0, 1500); });
    await page.waitForFunction(() => window.scrollY > 1000);
    const top = await page.evaluate(() => [document.querySelector('.set-menu').getBoundingClientRect().top, document.querySelector('.topbar').getBoundingClientRect().bottom]);
    assert.ok(top[0] >= top[1] && top[0] < top[1] + 40, `the menu sits under the top bar (${top})`);
    // and all of it can be reached in a low window
    const fits = await page.evaluate(() => { const m = document.querySelector('.set-menu'); return m.getBoundingClientRect().bottom <= window.innerHeight && m.scrollHeight > m.clientHeight; });
    assert.ok(fits, 'the menu ends inside the window and scrolls by itself');
  }));

// ---- leaving a section with edits that are not saved ------------------------------------------------

test('unsaved edits: another section asks first; declining keeps the edits and the address, accepting leaves', () =>
  withPage({ ...AS_ALICE, hash: '#/settings/access' }, async ({ page, stub }) => {
    await editAccess(page);
    await item(page, 'Backup').click();
    await leaveDialog(page).waitFor();
    assert.match(await leaveDialog(page).textContent(), /Your changes to "Who may do what" have not been saved and will be lost\./);
    await leaveDialog(page).getByRole('button', { name: 'Keep editing' }).click();
    await atHash(page, '#/settings/access');
    assert.deepEqual(await shown(page), ['Who may do what']);
    assert.deepEqual(await currentItem(page), ['Who may do what']);
    assert.equal(await addRecipes(page).inputValue(), 'admin', 'what was chosen is still there');
    // and it can still be saved
    await item(page, 'Backup').click();
    await leaveDialog(page).getByRole('button', { name: 'Leave' }).click();
    await atHash(page, '#/settings/backup');
    await opened(page, 'Backup');
    assert.equal(stub.requests('PUT', '/api/settings').length, 0);
    // what was given up is gone
    await item(page, 'Who may do what').click();
    await opened(page, 'Who may do what');
    assert.equal(await addRecipes(page).inputValue(), 'user');
  }));

test('unsaved edits: another page and Back ask too; the tab asks when it is closed', () =>
  withPage({ ...AS_ALICE, hash: '#/settings/people' }, async ({ page }) => {
    await ready(page);
    await item(page, 'Who may do what').click();
    await editAccess(page);
    assert.equal(await page.evaluate(() => { const e = new Event('beforeunload', { cancelable: true }); window.dispatchEvent(e); return e.defaultPrevented; }), true);
    // Back
    await page.goBack();
    await leaveDialog(page).getByRole('button', { name: 'Keep editing' }).click();
    await atHash(page, '#/settings/access');
    assert.equal(await addRecipes(page).inputValue(), 'admin');
    assert.deepEqual(await shown(page), ['Who may do what']);
    assert.deepEqual(await currentItem(page), ['Who may do what']);
    // another page
    await page.locator('.settings-page .page-head .back-link').click();
    await leaveDialog(page).getByRole('button', { name: 'Keep editing' }).click();
    await atHash(page, '#/settings/access');
    assert.equal(await addRecipes(page).inputValue(), 'admin');
    // and away
    await goTo(page, '#/library');
    await leaveDialog(page).getByRole('button', { name: 'Leave' }).click();
    await page.getByRole('heading', { name: 'Library', level: 1 }).waitFor();
    assert.equal(await page.evaluate(() => { const e = new Event('beforeunload', { cancelable: true }); window.dispatchEvent(e); return e.defaultPrevented; }), false);
  }));

test('unsaved edits: a section with nothing changed leaves at once, also after a save and after an edit that was taken back', () =>
  withPage({ ...AS_ALICE, hash: '#/settings/access' }, async ({ page, stub }) => {
    await addRecipes(page).waitFor();
    // nothing changed
    await item(page, 'Logging in').click();
    await opened(page, 'Logging in');
    assert.equal(await leaveDialog(page).count(), 0);
    // changed and taken back
    await item(page, 'Who may do what').click();
    await editAccess(page);
    await addRecipes(page).selectOption('user');
    await item(page, 'Backup').click();
    await opened(page, 'Backup');
    assert.equal(await leaveDialog(page).count(), 0);
    // changed and saved
    await item(page, 'Who may do what').click();
    await editAccess(page);
    await access(page).getByRole('button', { name: 'Save', exact: true }).click();
    await access(page).locator('.cfg-saved').waitFor();
    assert.equal(stub.requests('PUT', '/api/settings').length, 1);
    await item(page, 'People').click();
    await opened(page, 'People');
    assert.equal(await leaveDialog(page).count(), 0);
    // People and Backup act at once: a half-typed name in "Add a person" is not asked about
    await ready(page);
    await people(page).locator('input[name=account-name]').fill('half');
    await item(page, 'Backup').click();
    await opened(page, 'Backup');
    assert.equal(await leaveDialog(page).count(), 0);
    assert.equal(stub.requests('GET', '/api/settings').length, 1);
  }));

// ---- phones -----------------------------------------------------------------------------------------

test('settings on a phone: #/settings is the menu alone; an item opens its section alone, with a link back to the menu', () =>
  withPage({ ...AS_ALICE, viewport: PHONE, context: { hasTouch: true } }, async ({ page, stub }) => {
    await item(page, 'People').waitFor();
    assert.equal(await page.getByRole('heading', { name: 'Settings', level: 1 }).isVisible(), true);
    assert.equal(await page.locator('.set-section').count(), 0, 'no section is loaded behind the menu');
    assert.equal(stub.requests('GET', '/api/accounts').length, 0);
    assert.deepEqual(await currentItem(page), []);
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth), 0);
    const width = await page.evaluate(() => document.querySelector('.settings-page').clientWidth);
    for (const [, label] of SECTIONS) {
      const b = await item(page, label).boundingBox();
      assert.ok(b.height >= 44, `${label}: at least 44px high (${b.height})`);
      assert.ok(b.width >= width - 40, `${label}: as wide as the page (${b.width} of ${width})`);
    }
    await item(page, 'Backup').click();
    await atHash(page, '#/settings/backup');
    await opened(page, 'Backup');
    assert.equal(await nav(page).isVisible(), false, 'the menu is not shown next to a section');
    assert.equal(await page.getByRole('region', { name: 'Backup' }).isVisible(), true);
    assert.equal(await page.title(), 'Backup · Settings · Simmer');
    // the page heading is still there for a screen reader
    assert.equal(await page.getByRole('heading', { name: 'Settings', level: 1 }).count(), 1);
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth), 0);
    const back = page.getByRole('region', { name: 'Backup' }).getByRole('link', { name: 'Settings', exact: true });
    assert.ok((await back.boundingBox()).height >= 44);
    await back.click();
    await atHash(page, '#/settings');
    await page.waitForFunction(() => document.activeElement === document.querySelector('.settings-page h1'));
    assert.equal(await nav(page).isVisible(), true);
    assert.equal(await page.getByRole('region', { name: 'Backup' }).count(), 0);
    assert.equal(await page.title(), 'Settings · Simmer');
    // a section with edits asks before the menu takes its place
    await item(page, 'Who may do what').click();
    await editAccess(page);
    await access(page).getByRole('link', { name: 'Settings', exact: true }).click();
    await leaveDialog(page).getByRole('button', { name: 'Keep editing' }).click();
    await atHash(page, '#/settings/access');
    assert.equal(await access(page).isVisible(), true);
    assert.equal(await addRecipes(page).inputValue(), 'admin');
    await access(page).getByRole('link', { name: 'Settings', exact: true }).click();
    await leaveDialog(page).getByRole('button', { name: 'Leave' }).click();
    await atHash(page, '#/settings');
    await item(page, 'Who may do what').waitFor();
    assert.equal(await page.locator('.set-section').count(), 0);
  }));

test('settings: the window is resized across the breakpoint: the address stays and the page follows', () =>
  withPage({ ...AS_ALICE, viewport: PHONE }, async ({ page }) => {
    await item(page, 'People').waitFor();
    assert.equal(await page.locator('.set-section').count(), 0);
    // wide: the first section appears next to the menu
    await page.setViewportSize({ width: 1280, height: 800 });
    await ready(page);
    assert.equal(await hash(page), '#/settings');
    assert.deepEqual(await currentItem(page), ['People']);
    assert.equal(await nav(page).isVisible(), true);
    // narrow again: the menu alone
    await page.setViewportSize(PHONE);
    await page.waitForFunction(() => !document.querySelector('.set-menu [aria-current]'));
    assert.equal(await people(page).count(), 0);
    assert.equal(await nav(page).isVisible(), true);
    // a section that is open stays the open one in both layouts
    await item(page, 'Who may do what').click();
    await editAccess(page);
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.waitForFunction(() => document.querySelector('.set-menu').getBoundingClientRect().width > 0);
    assert.deepEqual(await shown(page), ['Who may do what']);
    assert.deepEqual(await currentItem(page), ['Who may do what']);
    assert.equal(await addRecipes(page).inputValue(), 'admin', 'the edits are kept');
    assert.equal(await hash(page), '#/settings/access');
    assert.equal(await page.locator('.set-back').isVisible(), false);
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth), 0);
  }));

// ---- who sees what ----------------------------------------------------------------------------------

test('settings for somebody who is not an administrator but may open the page: People and Backup, and only their groups', async () => {
  const AS_UMA = { login: 'Uma', hash: '#/settings', stub: { accounts: ACCOUNTS, access: { preset: 'shared', levels: { admin: 'user' } } }, allowHttp: [403] };
  await withPage(AS_UMA, async ({ page, stub }) => {
    // the accounts are an administrator's: the section says what the server answered
    await people(page).locator('.banner').waitFor();
    const groups = await nav(page).locator('.set-group').evaluateAll((gs) => gs.map((g) => [g.querySelector('.set-group-title').textContent, [...g.querySelectorAll('a')].map((a) => a.textContent)]));
    assert.deepEqual(groups, [['People & access', ['People']], ['Server', ['Backup']]], 'the AI group is not shown');
    assert.deepEqual(await currentItem(page), ['People']);
    const m = await nav(page).boundingBox();
    const c = await people(page).boundingBox();
    assert.ok(m.x + m.width <= c.x && m.height > 0);
    await item(page, 'Backup').click();
    await opened(page, 'Backup');
    assert.equal(await page.locator('.set-mark-dot').count(), 0);
    assert.equal(stub.requests('GET', '/api/settings').length, 0, 'the settings are not asked for');
  });
  await withPage({ ...AS_UMA, viewport: PHONE, context: { hasTouch: true } }, async ({ page }) => {
    await item(page, 'Backup').waitFor();
    assert.deepEqual(await nav(page).getByRole('link').allTextContents(), ['People', 'Backup']);
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth), 0);
  });
});

// ---- a value that waits for a restart ---------------------------------------------------------------

test('restart marker: "Other settings" is marked in the menu while a value waits for a restart, from the one answer, and follows a save', async () => {
  const pending = { ...AS_ALICE, stub: { ...AS_ALICE.stub, settings: { file: {}, restartPending: ['server.bind'] } } };
  await withPage(pending, async ({ page, stub }) => {
    // on People, before a section of the server's settings was opened
    await ready(page);
    await item(page, 'Other settings (restart needed)').waitFor();
    assert.equal(await nav(page).locator('.set-mark-dot').count(), 1);
    assert.equal(await item(page, 'Other settings (restart needed)').locator('.set-mark-dot').isVisible(), true);
    await item(page, 'Other settings (restart needed)').click();
    await opened(page, 'Other settings');
    assert.equal(stub.requests('GET', '/api/settings').length, 1, 'no request of its own');
    // the server was restarted meanwhile; the answer of the next save says that nothing waits
    stub.opts.settings.restartPending = [];
    await item(page, 'Who may do what').click();
    await editAccess(page);
    await access(page).getByRole('button', { name: 'Save', exact: true }).click();
    await access(page).locator('.cfg-saved').waitFor();
    await item(page, 'Other settings').waitFor();
    assert.equal(await nav(page).locator('.set-mark-dot').count(), 0);
    // and the other way round
    stub.opts.settings.restartPending = ['server.bind'];
    await addRecipes(page).selectOption('user');
    await access(page).getByRole('button', { name: 'Save', exact: true }).click();
    await item(page, 'Other settings (restart needed)').waitFor();
    assert.equal(stub.requests('GET', '/api/settings').length, 1);
  });
  await withPage(AS_ALICE, async ({ page }) => {
    await ready(page);
    await page.waitForTimeout(200);
    assert.equal(await nav(page).locator('.set-mark-dot').count(), 0);
    assert.equal(await item(page, 'Other settings').count(), 1);
  });
});

test('restart marker: the menu does not wait for the settings', () =>
  withPage({ ...AS_ALICE, hash: '#/' }, async ({ page }) => {
    await page.locator('.home, main h1').first().waitFor();
    let release;
    const held = new Promise((r) => { release = r; });
    await page.route('**/api/settings', async (route) => { await held; await route.continue(); });
    await goTo(page, '#/settings');
    await ready(page);
    assert.equal(await nav(page).getByRole('link').count(), 13, 'the menu is there while the answer is on its way');
    release();
  }));

// ---- People: the list and the rules ---------------------------------------------------------------

test('people: the accounts with role and dates; the rules are shown instead of controls that would be refused', () =>
  withPage(AS_ALICE, async ({ page }) => {
    await ready(page);
    assert.deepEqual(await people(page).locator('.people-name').allTextContents(), ['admin', 'bo', 'Uma'], 'the fallback administrator first, then by name');
    assert.equal(await people(page).locator('.people-count').textContent(), '3 accounts.');
    const rules = await people(page).getByRole('list', { name: 'Rules' }).innerText();
    assert.match(rules, /The account named admin is the fallback administrator\. It cannot be removed or made a user\./);
    assert.match(rules, /The last administrator cannot be removed or made a user\./);
    assert.match(rules, /Names compare without regard to capitals: Uma and uma are one account\./);
    // admin: no role control, no Remove, and why
    const admin = row(page, 'admin');
    assert.equal(await admin.getByRole('combobox').count(), 0);
    assert.equal(await admin.getByRole('button', { name: 'Remove admin' }).count(), 0);
    assert.equal(await admin.locator('.people-role-fixed').textContent(), 'Administrator');
    assert.match(await admin.locator('.people-fixed').textContent(), /fallback administrator: always an administrator, and cannot be removed\. Its password can be changed\./);
    assert.ok(await admin.getByRole('button', { name: 'Set a new password for admin' }).isVisible());
    // the others: a role control named for the account, the dates, both buttons
    const uma = row(page, 'Uma');
    assert.equal(await uma.getByRole('combobox', { name: 'Role of Uma' }).inputValue(), 'user');
    assert.equal(await row(page, 'bo').getByRole('combobox', { name: 'Role of bo' }).inputValue(), 'admin');
    assert.match(await uma.locator('.people-dates').textContent(), /Added \S+/);
    assert.ok(await uma.getByRole('button', { name: 'Remove Uma' }).isVisible());
    assert.equal(await people(page).locator('.people-you').count(), 0, 'the directory administrator is not one of the local accounts');
  }));

test('people: the last administrator cannot be demoted or removed, and the row says what to do first', () =>
  withPage({ login: 'bo', hash: '#/settings', stub: { accounts: [{ name: 'bo', password: 'bopass123', role: 'admin' }, { name: 'Uma', password: 'umapass12', role: 'user' }] } }, async ({ page }) => {
    await ready(page);
    const bo = row(page, 'bo');
    assert.equal(await bo.getByRole('combobox').count(), 0);
    assert.equal(await bo.getByRole('button', { name: 'Remove bo' }).count(), 0);
    assert.match(await bo.locator('.people-fixed').textContent(), /The last administrator: cannot be removed or made a user\. Make another account an administrator first\./);
    assert.equal(await bo.locator('.people-you').textContent(), 'you');
    // once there is a second administrator the controls are there
    await row(page, 'Uma').getByRole('combobox', { name: 'Role of Uma' }).selectOption('admin');
    await row(page, 'bo').getByRole('combobox', { name: 'Role of bo' }).waitFor();
    assert.ok(await row(page, 'bo').getByRole('button', { name: 'Remove bo' }).isVisible());
  }));

test('people: local accounts switched off: the section says so and offers nothing else', () =>
  withPage({ login: 'alice', hash: '#/settings', stub: { admins: ['alice'], localAccounts: false }, allowHttp: [403] }, async ({ page }) => {
    const off = people(page).locator('.people-off');
    await off.waitFor();
    assert.match(await off.textContent(), /Local accounts are switched off on this server \(setting auth\.local\.enabled\)\. People log in with the directory/);
    assert.equal(await people(page).locator('form, button, select, input, ul').count(), 0);
    // the rest of the page is unaffected
    await item(page, 'Backup').click();
    await page.getByRole('region', { name: 'Backup' }).getByRole('link', { name: 'Export backup', exact: true }).waitFor();
  }));

test('people: switched off while the page is open: the refusal (403 local_accounts_off) turns the section into the notice', () =>
  withPage({ ...AS_ALICE, allowHttp: [403] }, async ({ page, stub }) => {
    await ready(page);
    stub.opts.localAccounts = false;
    await row(page, 'Uma').getByRole('combobox', { name: 'Role of Uma' }).selectOption('admin');
    await people(page).locator('.people-off').waitFor();
    assert.equal(await people(page).locator('form, select').count(), 0);
  }));

// ---- People: add ------------------------------------------------------------------------------------

test('people, add: the password fields are never filled in, have the right autocomplete, a show/hide control and the minimum length', () =>
  withPage(AS_ALICE, async ({ page }) => {
    await ready(page);
    const form = people(page).getByRole('form', { name: 'Add a person' });
    const pw = box(form, 'Password');
    const again = box(form, 'Password, again');
    for (const f of [pw, again]) {
      assert.equal(await f.getAttribute('type'), 'password');
      assert.equal(await f.getAttribute('autocomplete'), 'new-password');
      assert.equal(await f.inputValue(), '');
      assert.equal(await f.getAttribute('value'), null, 'no value in the markup');
    }
    assert.match(await describedBy(pw), /At least 8 characters\./);
    assert.equal(await form.getByLabel('Name').getAttribute('autocomplete'), 'off');
    assert.match(await describedBy(form.getByLabel('Name')), /Capitals make no difference: Uma and uma are one account\./);
    // show and hide
    await pw.fill('secret-123');
    const show = form.getByRole('button', { name: 'Show the password', exact: true });
    assert.equal(await show.getAttribute('aria-pressed'), 'false');
    await show.click();
    assert.equal(await pw.getAttribute('type'), 'text');
    const hide = form.getByRole('button', { name: 'Hide the password', exact: true });
    assert.equal(await hide.getAttribute('aria-pressed'), 'true');
    assert.equal(await again.getAttribute('type'), 'password', 'each field has its own control');
    await hide.click();
    assert.equal(await pw.getAttribute('type'), 'password');
  }));

test('people, add: what the server would refuse is said before the request; then the person is added and the form is emptied', () =>
  withPage(AS_ALICE, async ({ page, stub }) => {
    await ready(page);
    const form = people(page).getByRole('form', { name: 'Add a person' });
    const name = form.getByLabel('Name');
    const pw = box(form, 'Password');
    const again = box(form, 'Password, again');
    const add = form.getByRole('button', { name: 'Add person' });
    const posts = () => stub.requests('POST', '/api/accounts').length;

    await add.click();
    assert.match(await describedBy(name), /Enter a name\./);
    assert.equal(await name.getAttribute('aria-invalid'), 'true');
    await name.fill('no spaces');
    await add.click();
    assert.match(await describedBy(name), /A name is 1 to 64 letters, digits, dots, underscores or hyphens\./);
    // names compare without case
    await name.fill('UMA');
    await add.click();
    assert.match(await describedBy(name), /There is already an account named Uma\. Names compare without regard to capitals\./);
    await name.fill('carl');
    await pw.fill('short');
    await add.click();
    assert.match(await describedBy(pw), /The password must be at least 8 characters long\./);
    assert.equal(await page.evaluate(() => document.activeElement.name), 'account-password');
    await pw.fill('long-enough-1');
    await again.fill('long-enough-2');
    await add.click();
    assert.match(await describedBy(again), /The two passwords are not the same\./);
    // the reserved name
    await name.fill('Admin2');
    await again.fill('long-enough-1');
    assert.equal(posts(), 0, 'nothing was sent so far');

    await name.fill('carl');
    await form.getByLabel('Role').selectOption('admin');
    await add.click();
    await row(page, 'carl').waitFor();
    assert.deepEqual(stub.requests('POST', '/api/accounts')[0].body, { name: 'carl', password: 'long-enough-1', role: 'admin' });
    assert.equal(await toastText(page), 'carl added as an administrator.');
    assert.equal(await row(page, 'carl').getByRole('combobox', { name: 'Role of carl' }).inputValue(), 'admin');
    // cleared after use
    assert.deepEqual([await name.inputValue(), await pw.inputValue(), await again.inputValue(), await form.getByLabel('Role').inputValue()], ['', '', '', 'user']);
    assert.equal(await people(page).locator('.people-count').textContent(), '4 accounts.');
  }));

test('people, add: the server\'s refusals are shown next to the field they are about (409 taken, 400 with its reason)', () =>
  withPage({ ...AS_ALICE, allowHttp: [400, 409] }, async ({ page, stub }) => {
    await ready(page);
    const form = people(page).getByRole('form', { name: 'Add a person' });
    const fill = async (n) => { await form.getByLabel('Name').fill(n); await box(form, 'Password').fill('long-enough-1'); await box(form, 'Password, again').fill('long-enough-1'); };
    // somebody else added the same name in the meantime
    await fill('dora');
    stub.accounts.set('dora', { name: 'Dora', password: 'x', role: 'user', created_at: '2026-12-01T10:00:00Z', updated_at: '2026-12-01T10:00:00Z' });
    await form.getByRole('button', { name: 'Add person' }).click();
    await page.waitForFunction(() => document.activeElement && document.activeElement.name === 'account-name' && document.activeElement.getAttribute('aria-invalid') === 'true');
    assert.match(await describedBy(form.getByLabel('Name')), /There is already a local account named dora\. Names compare without regard to capitals\./);
    assert.equal(await people(page).locator('.people-add .banner').count(), 0, 'not a banner somewhere else');
    // a 400 about the password goes to the password
    await fill('erin');
    stub.override('POST', '/api/accounts', 400, { error: { code: 'bad_request', message: 'the password must be at most 1024 bytes long' } });
    await form.getByRole('button', { name: 'Add person' }).click();
    await page.waitForFunction(() => document.activeElement && document.activeElement.name === 'account-password' && document.activeElement.getAttribute('aria-invalid') === 'true');
    assert.match(await describedBy(box(form, 'Password')), /The password must be at most 1024 bytes long\./);
    assert.equal(await box(form, 'Password').inputValue(), '', 'a password the server refused is not kept in the form');
    // a 400 about the role goes to the role
    await fill('erin');
    stub.override('POST', '/api/accounts', 400, { error: { code: 'bad_request', message: 'role must be "user" or "admin"' } });
    await form.getByRole('button', { name: 'Add person' }).click();
    await page.waitForFunction(() => document.activeElement && document.activeElement.name === 'account-role');
    assert.match(await describedBy(form.getByLabel('Role')), /Role must be "user" or "admin"\./);
  }));

// ---- People: role, password, remove ------------------------------------------------------------

test('people, role: changing it sends the new role and says that the sessions ended; a refusal (409) is shown in that row and the control goes back', () =>
  withPage({ ...AS_ALICE, allowHttp: [409] }, async ({ page, stub }) => {
    await ready(page);
    const sel = () => row(page, 'Uma').getByRole('combobox', { name: 'Role of Uma' });
    await sel().selectOption('admin');
    await waitForRequests(stub, 'PUT', '/api/accounts/Uma/role');
    assert.deepEqual(stub.requests('PUT', '/api/accounts/Uma/role')[0].body, { role: 'admin' });
    await page.locator('#toasts .toast', { hasText: 'Uma is now an administrator. Their sessions have ended.' }).waitFor();
    assert.equal(stub.accounts.get('uma').role, 'admin');
    await page.waitForFunction(() => document.activeElement && document.activeElement.getAttribute('aria-label') === 'Role of Uma', null, { timeout: 2000 });
    // the server refuses (the picture here was out of date)
    stub.override('PUT', '/api/accounts/Uma/role', 409, { error: { code: 'conflict', message: 'Uma is the last administrator; make another account an administrator first' } });
    await sel().selectOption('user');
    const alert = row(page, 'Uma').getByRole('alert');
    await alert.waitFor();
    assert.match(await alert.textContent(), /Uma is the last administrator; make another account an administrator first\./);
    assert.equal(await sel().inputValue(), 'admin', 'the control shows what is true');
    assert.equal(await row(page, 'bo').getByRole('alert').count(), 0, 'only in the row that caused it');
    await alert.getByRole('button', { name: 'Dismiss' }).click();
    assert.equal(await row(page, 'Uma').getByRole('alert').count(), 0);
  }));

test('people, set password: a dialog named for the account; checked, sent, emptied; the account\'s sessions end', () =>
  withPage({ ...AS_ALICE, allowHttp: [400] }, async ({ page, stub, context }) => {
    await ready(page);
    // Uma is logged in somewhere
    const there = await context.browser().newContext({ baseURL: stub.url });
    assert.equal((await there.request.post('/api/login', { data: { uid: 'uma', password: 'umapass12' } })).status(), 200);
    assert.equal((await (await there.request.get('/api/me')).json()).uid, 'Uma');

    await row(page, 'Uma').getByRole('button', { name: 'Set a new password for Uma' }).click();
    const dlg = page.getByRole('dialog', { name: 'Set a new password for Uma' });
    await dlg.waitFor();
    assert.match(await dlg.textContent(), /Uma is logged out on every device and logs in again with the new password\./);
    const pw = box(dlg, 'New password');
    const again = box(dlg, 'New password, again');
    assert.deepEqual([await pw.getAttribute('autocomplete'), await again.getAttribute('autocomplete'), await pw.inputValue()], ['new-password', 'new-password', '']);
    assert.match(await describedBy(pw), /At least 8 characters\./);
    await pw.fill('new-pass-1');
    await again.fill('new-pass-2');
    await dlg.getByRole('button', { name: 'Set password' }).click();
    assert.match(await describedBy(again), /The two passwords are not the same\./);
    assert.equal(stub.requests('PUT', '/api/accounts/Uma/password').length, 0);
    // the server's own reason (400) is shown at the field
    stub.override('PUT', '/api/accounts/Uma/password', 400, { error: { code: 'bad_request', message: 'the password must be at most 1024 bytes long' } });
    await again.fill('new-pass-1');
    await dlg.getByRole('button', { name: 'Set password' }).click();
    await page.waitForFunction(() => /at most 1024 bytes/.test(document.querySelector('dialog .field-error:not([hidden])')?.textContent || ''));
    await dlg.getByRole('button', { name: 'Set password' }).click();
    await dlg.waitFor({ state: 'detached' });
    assert.deepEqual(stub.requests('PUT', '/api/accounts/Uma/password').pop().body, { password: 'new-pass-1' });
    await page.locator('#toasts .toast', { hasText: 'Password of Uma changed. Their sessions have ended.' }).waitFor();
    assert.equal((await (await there.request.get('/api/me')).json()).uid, null, 'Uma is logged out');
    assert.equal((await there.request.post('/api/login', { data: { uid: 'Uma', password: 'new-pass-1' } })).status(), 200);
    await there.close();
    await page.waitForFunction(() => document.activeElement && document.activeElement.getAttribute('aria-label') === 'Set a new password for Uma', null, { timeout: 2000 });
  }));

test('people, remove: the confirmation names the account; Cancel changes nothing; a refusal (409) is shown in the row', () =>
  withPage({ ...AS_ALICE, allowHttp: [409] }, async ({ page, stub }) => {
    await ready(page);
    await row(page, 'Uma').getByRole('button', { name: 'Remove Uma' }).click();
    let dlg = page.getByRole('dialog', { name: 'Remove the account Uma?' });
    await dlg.waitFor();
    assert.match(await dlg.textContent(), /Uma can no longer log in, and is logged out on every device at once\. The recipes stay as they are\./);
    assert.equal(await page.evaluate(() => document.activeElement.textContent.trim()), 'Cancel', 'the safe button has the focus');
    await dlg.getByRole('button', { name: 'Cancel' }).click();
    await dlg.waitFor({ state: 'detached' });
    assert.equal(stub.requests('DELETE', '/api/accounts/').length, 0);
    // refused by the server
    stub.override('DELETE', '/api/accounts/bo', 409, { error: { code: 'conflict', message: 'bo is the last administrator and cannot be removed' } });
    await row(page, 'bo').getByRole('button', { name: 'Remove bo' }).click();
    await page.getByRole('dialog', { name: 'Remove the account bo?' }).getByRole('button', { name: 'Remove bo' }).click();
    const alert = row(page, 'bo').getByRole('alert');
    await alert.waitFor();
    assert.match(await alert.textContent(), /bo is the last administrator and cannot be removed\./);
    assert.ok(stub.accounts.has('bo'));
    // and for real
    await row(page, 'Uma').getByRole('button', { name: 'Remove Uma' }).click();
    dlg = page.getByRole('dialog', { name: 'Remove the account Uma?' });
    await dlg.getByRole('button', { name: 'Remove Uma' }).click();
    await row(page, 'Uma').waitFor({ state: 'detached' });
    assert.equal(stub.requests('DELETE', '/api/accounts/Uma').length, 1);
    assert.equal(stub.accounts.has('uma'), false);
    await page.locator('#toasts .toast', { hasText: 'The account Uma is removed.' }).waitFor();
    assert.equal(await people(page).locator('.people-count').textContent(), '2 accounts.');
  }));

test('people, your own account: "Change my password" keeps you logged in; changing your own role asks first and logs you out', () =>
  withPage(AS_BO, async ({ page, stub }) => {
    await ready(page);
    const bo = row(page, 'bo');
    assert.equal(await bo.locator('.people-you').textContent(), 'you');
    await bo.getByRole('button', { name: 'Change my password' }).click();
    const pw = page.getByRole('dialog', { name: 'Change password' });
    await pw.waitFor();
    await pw.getByRole('button', { name: 'Cancel' }).click();
    // the role: a confirmation, then the session is over and the page leads to the login
    await bo.getByRole('combobox', { name: 'Role of bo' }).selectOption('user');
    const dlg = page.getByRole('dialog', { name: 'Change your own role?' });
    await dlg.waitFor();
    assert.match(await dlg.textContent(), /bo is the account you are logged in with\. Changing its role logs you out on every device, and you will no longer be able to open Settings\./);
    await dlg.getByRole('button', { name: 'Cancel' }).click();
    await dlg.waitFor({ state: 'detached' });
    await page.waitForFunction(() => document.querySelector('[data-account=bo] select').value === 'admin');
    assert.equal(stub.requests('PUT', '/api/accounts/bo/role').length, 0);
    await bo.getByRole('combobox', { name: 'Role of bo' }).selectOption('user');
    await page.getByRole('dialog', { name: 'Change your own role?' }).getByRole('button', { name: 'Make bo a user' }).click();
    await page.getByRole('heading', { name: 'Log in', level: 1 }).waitFor();
    assert.equal(await page.evaluate(() => location.hash), '#/login?next=%23%2Fsettings');
    assert.equal(stub.accounts.get('bo').role, 'user');
  }));

test('people on a phone: the rows stack, nothing scrolls sideways, the controls are large enough to touch', () =>
  withPage({ ...AS_ALICE, hash: '#/settings/people', viewport: PHONE, context: { hasTouch: true } }, async ({ page }) => {
    await ready(page);
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth), 0);
    for (const loc of [row(page, 'Uma').getByRole('button', { name: 'Remove Uma' }), row(page, 'Uma').getByRole('combobox'), people(page).getByRole('button', { name: 'Show the password', exact: true })]) {
      const b = await loc.boundingBox();
      assert.ok(b.height >= 44, `at least 44px high (${b.height})`);
    }
  }));

// ---- who gets there -----------------------------------------------------------------------------

test('settings under the presets: a user is told it is not available; a kiosk administrator who logs in manages the people; a private server asks for the login first', async () => {
  await withPage({ login: 'Uma', hash: '#/settings', stub: { accounts: ACCOUNTS } }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Not available', level: 1 }).waitFor();
    assert.equal(stub.requests('GET', '/api/accounts').length, 0, 'nothing is asked that would be refused');
  });
  await withPage({ login: 'admin', hash: '#/settings', stub: { accounts: ACCOUNTS, access: { preset: 'kiosk', levels: { add: 'anyone' } } } }, async ({ page }) => {
    await ready(page);
    assert.equal(await row(page, 'admin').locator('.people-you').textContent(), 'you');
    assert.ok(await row(page, 'admin').getByRole('button', { name: 'Change my password' }).isVisible());
  });
  await withPage({ hash: '#/settings', stub: { accounts: ACCOUNTS, access: { preset: 'private' } } }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Log in', level: 1 }).waitFor();
    await page.getByLabel('User name').fill('admin');
    await box(page, 'Password').fill('adminpass');
    await page.getByRole('button', { name: 'Log in' }).click();
    await ready(page);
  });
});

// ---- Change password (the menu) -----------------------------------------------------------------

test('change password: the menu item is there for a local account only', async () => {
  await withPage({ login: 'Uma', stub: { accounts: ACCOUNTS } }, async ({ page }) => {
    await openMenu(page);
    const items = await page.getByRole('menu', { name: 'Menu' }).getByRole('menuitem').allTextContents();
    assert.deepEqual(items, ['Library', 'Theme', 'Open on phone', 'Connect an AI assistant', 'Change password', 'Log out']);
  });
  // a directory user: the password is not kept here
  await withPage({ login: 'alice', stub: { accounts: ACCOUNTS } }, async ({ page }) => {
    await openMenu(page);
    assert.equal(await page.getByRole('menuitem', { name: 'Change password' }).count(), 0);
  });
  // a visitor
  await withPage({ stub: { accounts: ACCOUNTS } }, async ({ page }) => {
    await openMenu(page);
    assert.equal(await page.getByRole('menuitem', { name: 'Change password' }).count(), 0);
  });
});

test('change password: logging in through the form shows the item at once (POST /api/login says the account is local)', () =>
  withPage({ hash: '#/login', stub: { accounts: ACCOUNTS } }, async ({ page }) => {
    await page.getByLabel('User name').fill('uma');
    await box(page, 'Password').fill('umapass12');
    await page.getByRole('button', { name: 'Log in' }).click();
    await page.waitForFunction(() => document.querySelector('#account').dataset.user === 'Uma');
    await openMenu(page);
    assert.ok(await page.getByRole('menuitem', { name: 'Change password' }).isVisible());
  }));

test('change password: old password, new password twice; the server answers with a new session and the page carries on logged in', () =>
  withPage({ login: 'Uma', stub: { accounts: ACCOUNTS }, allowHttp: [403] }, async ({ page, stub }) => {
    await openMenu(page);
    await page.getByRole('menuitem', { name: 'Change password' }).click();
    const dlg = page.getByRole('dialog', { name: 'Change password' });
    await dlg.waitFor();
    const old = box(dlg, 'Current password');
    const pw = box(dlg, 'New password');
    const again = box(dlg, 'New password, again');
    assert.deepEqual([await old.getAttribute('autocomplete'), await pw.getAttribute('autocomplete'), await again.getAttribute('autocomplete')], ['current-password', 'new-password', 'new-password']);
    assert.deepEqual([await old.inputValue(), await pw.inputValue(), await again.inputValue()], ['', '', '']);
    assert.equal(await dlg.locator('input[autocomplete=username]').inputValue(), 'Uma', 'a password manager is told whose password this is');
    assert.equal(await page.evaluate(() => document.activeElement.name), 'current-password');
    assert.match(await describedBy(pw), /At least 8 characters\./);
    const submit = dlg.getByRole('button', { name: 'Change password' });
    const sent = () => stub.requests('PUT', '/api/me/password').length;

    await submit.click();
    assert.match(await describedBy(old), /Enter your current password\./);
    await old.fill('not-it-at-all');
    await pw.fill('fresh-pass-1');
    await again.fill('fresh-pass-2');
    await submit.click();
    assert.match(await describedBy(again), /The two passwords are not the same\./);
    assert.equal(sent(), 0);
    // a wrong old password: said at that field, which is emptied
    await again.fill('fresh-pass-1');
    await submit.click();
    await page.waitForFunction(() => document.activeElement && document.activeElement.name === 'current-password' && document.activeElement.getAttribute('aria-invalid') === 'true');
    assert.match(await describedBy(old), /The current password is wrong\./);
    assert.equal(await old.inputValue(), '');
    assert.equal(sent(), 1);
    // right this time
    const before = [...stub.sessions.values()].find((s) => s.uid === 'Uma').csrf;
    await old.fill('umapass12');
    await submit.click();
    await dlg.waitFor({ state: 'detached' });
    assert.deepEqual(stub.requests('PUT', '/api/me/password').pop().body, { old_password: 'umapass12', new_password: 'fresh-pass-1' });
    await page.locator('#toasts .toast', { hasText: 'Password changed. You are still logged in here; other devices are logged out.' }).waitFor();
    const now = [...stub.sessions.values()].filter((s) => s.uid === 'Uma');
    assert.equal(now.length, 1, 'the old session ended, a new one began');
    assert.notEqual(now[0].csrf, before);
    assert.equal(stub.accounts.get('uma').password, 'fresh-pass-1');
    // still logged in, and the next change carries the new session's token
    assert.equal(await page.locator('#account').getAttribute('data-user'), 'Uma');
    await openMenu(page);
    await page.getByRole('menuitem', { name: 'Log out' }).click();
    await page.locator('#toasts .toast', { hasText: 'You are logged out.' }).waitFor();
    assert.equal(stub.requests('POST', '/api/logout')[0].headers['x-csrf-token'], now[0].csrf);
  }));

test('change password: the rate limit and "kept in the directory" each get a clear message, and nothing typed is kept', () =>
  withPage({ login: 'Uma', stub: { accounts: ACCOUNTS }, allowHttp: [409, 429] }, async ({ page, stub }) => {
    await openMenu(page);
    await page.getByRole('menuitem', { name: 'Change password' }).click();
    const dlg = page.getByRole('dialog', { name: 'Change password' });
    const fill = async () => { await box(dlg, 'Current password').fill('umapass12'); await box(dlg, 'New password').fill('fresh-pass-1'); await box(dlg, 'New password, again').fill('fresh-pass-1'); };
    await fill();
    stub.override('PUT', '/api/me/password', 429, { error: { code: 'busy', message: 'too many login attempts; try again in a few minutes' } });
    await dlg.getByRole('button', { name: 'Change password' }).click();
    await dlg.getByRole('alert').waitFor();
    assert.equal((await dlg.getByRole('alert').textContent()).trim(), 'Too many attempts. Wait a few minutes, then try again.');
    assert.deepEqual([await box(dlg, 'Current password').inputValue(), await box(dlg, 'New password').inputValue()], ['', '']);
    await fill();
    stub.override('PUT', '/api/me/password', 409, { error: { code: 'conflict', message: "this account's password is kept in the LDAP directory and cannot be changed here" } });
    await dlg.getByRole('button', { name: 'Change password' }).click();
    await page.waitForFunction(() => /kept in the directory/.test(document.querySelector('dialog [role=alert]')?.textContent || ''));
    assert.equal((await dlg.getByRole('alert').textContent()).trim(), 'The password of this account is kept in the directory (LDAP), not on this server, so it cannot be changed here.');
    assert.equal(stub.accounts.get('uma').password, 'umapass12');
    // closing leaves nothing behind
    await fill();
    await page.keyboard.press('Escape');
    await dlg.waitFor({ state: 'detached' });
    assert.equal(await page.evaluate(() => document.activeElement.classList.contains('menu-button')), true, 'the focus is back on the menu button');
  }));

test('change password: the real limit (eight wrong passwords) ends in the rate-limit message', () =>
  withPage({ login: 'Uma', stub: { accounts: ACCOUNTS }, allowHttp: [403, 429] }, async ({ page, stub }) => {
    stub.passwordFailures.set('Uma', 8);
    await openMenu(page);
    await page.getByRole('menuitem', { name: 'Change password' }).click();
    const dlg = page.getByRole('dialog', { name: 'Change password' });
    await box(dlg, 'Current password').fill('wrong-wrong');
    await box(dlg, 'New password').fill('fresh-pass-1');
    await box(dlg, 'New password, again').fill('fresh-pass-1');
    await dlg.getByRole('button', { name: 'Change password' }).click();
    await dlg.getByRole('alert').waitFor();
    assert.match(await dlg.getByRole('alert').textContent(), /Too many attempts\. Wait a few minutes, then try again\./);
  }));
