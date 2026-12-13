'use strict';
// Login, logout, CSRF token handling and auth-related error display (shell, views/login.js,
// core/api.js, core/state.js).
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
after(closeBrowser);

async function login(page, uid = 'alice', password = 'pw') {
  await page.evaluate(() => { location.hash = '#/login'; });
  await page.getByRole('heading', { name: 'Log in', level: 1 }).waitFor();
  await page.getByLabel('User name').fill(uid);
  await page.getByLabel('Password').fill(password);
  await page.getByRole('button', { name: 'Log in' }).click();
}
const accountButton = (page) => page.getByRole('button', { name: /^Menu, logged in as / });
async function openAccountMenu(page) {
  await accountButton(page).click();
  const m = page.getByRole('menu', { name: 'Menu' });
  await m.waitFor();
  return m;
}
async function logout(page) {
  await openAccountMenu(page);
  await page.getByRole('menuitem', { name: 'Log out' }).click();
}
/** A write through the app's own api(), independent of any screen's markup. */
const write = (page, path, body) => page.evaluate(async ({ path, body }) => {
  const { api } = await import('/assets/js/core/api.js');
  const ui = await import('/assets/js/core/ui.js');
  try { await api(path, { method: 'POST', body }); return 'ok'; } catch (e) {
    const b = ui.errorBanner(e);
    b.id = 'test-banner';
    document.getElementById('test-banner')?.remove();
    document.querySelector('main').prepend(b);
    return e.status;
  }
}, { path, body });

test('login stores the CSRF token, writes send it, logout sends it and resets the header', () =>
  withPage({ stub: { admins: ['alice'] } }, async ({ page, stub }) => {
    await login(page);
    await accountButton(page).waitFor();
    assert.equal(await accountButton(page).getAttribute('aria-label'), 'Menu, logged in as alice');
    assert.equal(await accountButton(page).locator('.menu-button-mark').count(), 1, 'the mark on the icon says someone is logged in');
    const menu = await openAccountMenu(page);
    assert.match(await menu.textContent(), /alice.*Administrator/);
    await page.keyboard.press('Escape');
    const csrf = [...stub.sessions.values()][0].csrf;
    // a write carries the token (AI scale needs credentials)
    assert.equal(await write(page, '/api/recipes/bread/scale', { mode: 'ai', occurrence: 0, quantity: '1000' }), 'ok');
    const [scale] = await waitForRequests(stub, 'POST', /\/scale$/);
    assert.equal(scale.headers['x-csrf-token'], csrf);
    await logout(page);
    const [out] = await waitForRequests(stub, 'POST', '/api/logout');
    assert.equal(out.headers['x-csrf-token'], csrf);
    await page.locator('#account:not([data-user]) .menu-button').waitFor();
    assert.equal(await page.locator('.menu-button-mark').count(), 0, 'no mark when logged out');
    assert.equal(stub.sessions.size, 0);
    await page.locator('#toasts .toast', { hasText: 'You are logged out.' }).waitFor();
    assert.equal(await page.getByRole('link', { name: 'Add recipe' }).count(), 0, 'no Add recipe when logged out');
  }));

test('after a reload the token comes from /api/me', () =>
  withPage({ login: 'alice', hash: '#/r/bread' }, async ({ page, stub }) => {
    await accountButton(page).waitFor();
    const menu = await openAccountMenu(page);
    assert.match(await menu.textContent(), /alice/);
    assert.doesNotMatch(await menu.textContent(), /Administrator/);
    await page.getByRole('menuitem', { name: 'Log out' }).click();
    const [out] = await waitForRequests(stub, 'POST', '/api/logout');
    assert.ok(out.headers['x-csrf-token']);
    await page.locator('#account:not([data-user]) .menu-button').waitFor();
  }));

test('a failed logout (the session is still valid) says so and stays logged in', () =>
  withPage({ login: 'alice', hash: '#/r/bread', allowHttp: [500] }, async ({ page, stub }) => {
    await accountButton(page).waitFor();
    stub.override('POST', '/api/logout', 500, { error: { code: 'internal_error', message: 'logout failed' } });
    await logout(page);
    await page.locator('#logout-error', { hasText: 'logout failed' }).waitFor();
    assert.equal(await accountButton(page).count(), 1);
  }));

test('login redirects back to the page that asked for it', () =>
  withPage({ hash: '#/r/bread' }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    await page.getByRole('button', { name: 'Menu', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Log in' }).click();
    await page.getByRole('heading', { name: 'Log in', level: 1 }).waitFor();
    assert.equal(await page.evaluate(() => location.hash), '#/login?next=%23%2Fr%2Fbread');
    await page.getByLabel('User name').fill('alice');
    await page.getByLabel('Password').fill('pw');
    await page.getByLabel('Password').press('Enter');
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    assert.equal(await page.evaluate(() => location.hash), '#/r/bread');
    // a page that needs a login sends the user to log in and back again
    await page.evaluate(() => { location.hash = '#/login?next=%23%2Fnew'; });
    await page.getByRole('heading', { name: 'Add a recipe' }).waitFor();
    assert.equal(await page.evaluate(() => location.hash), '#/new', 'already logged in: straight to next');
  }));

test('the login form: labels, autocomplete, focus, only same-app redirects', () =>
  withPage({ hash: '#/login?next=https%3A%2F%2Fevil.example' }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Log in', level: 1 }).waitFor();
    assert.equal(await page.getByLabel('User name').getAttribute('autocomplete'), 'username');
    assert.equal(await page.getByLabel('Password').getAttribute('autocomplete'), 'current-password');
    assert.equal(await page.evaluate(() => document.activeElement.name), 'uid', 'the user name has the focus');
    assert.equal(await page.title(), 'Log in · Simmer');
    assert.equal(await page.locator('.topbar').isVisible(), false, 'the login card stands alone');
    assert.equal(await page.getByRole('link', { name: 'Simmer, all recipes' }).count(), 1, 'its wordmark links home');
    await page.getByRole('button', { name: 'Log in' }).click();
    await page.locator('form [role=alert]', { hasText: 'Enter your user name.' }).waitFor();
    await page.getByLabel('User name').fill('alice');
    await page.getByLabel('Password').fill('pw');
    await page.getByRole('button', { name: 'Log in' }).click();
    await page.waitForFunction(() => location.hash === '#/');
  }));

test('wrong password shows the server message and clears the password', () =>
  withPage({ allowHttp: [401] }, async ({ page }) => {
    await login(page, 'alice', 'nope');
    const err = page.locator('form [role=alert]');
    await err.waitFor();
    assert.equal(await err.textContent(), 'Login failed: invalid username or password');
    assert.equal(await page.inputValue('input[name=password]'), '');
    assert.equal(await page.evaluate(() => document.activeElement.name), 'password');
    assert.equal(await page.locator('#account:not([data-user]) .menu-button').count(), 1, 'still logged out');
  }));

test('a write with an expired session (401) says so and switches the header to "Log in"', () =>
  withPage({ login: 'alice', hash: '#/r/bread', allowHttp: [401] }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    await accountButton(page).waitFor();
    stub.sessions.clear(); // the server no longer knows the session
    assert.equal(await write(page, '/api/recipes/bread/ask', { question: 'Can I use spelt?', history: [] }), 401);
    const banner = page.locator('#test-banner');
    assert.match(await banner.textContent(), /not logged in, or your session has expired/);
    assert.equal(await banner.getAttribute('role'), 'alert');
    assert.equal(await banner.locator('a').getAttribute('href'), '#/login?next=%23%2Fr%2Fbread');
    await page.locator('#account:not([data-user]) .menu-button').waitFor();
    assert.equal(await accountButton(page).count(), 0);
    await page.getByRole('button', { name: 'Menu', exact: true }).click();
    assert.equal(await page.getByRole('menuitem', { name: 'Log in' }).getAttribute('href'), '#/login?next=%23%2Fr%2Fbread');
    assert.equal(await page.getByRole('menuitem', { name: 'Log out' }).count(), 0);
  }));

test('a stale CSRF token (403) refreshes it from /api/me', () =>
  withPage({ login: 'alice', hash: '#/r/bread', allowHttp: [403] }, async ({ page, stub }) => {
    await accountButton(page).waitFor();
    // the session was replaced (e.g. a login in another tab): same cookie, new token
    const [, s] = [...stub.sessions.entries()][0];
    s.csrf = 'rotated-token';
    assert.equal(await write(page, '/api/recipes/bread/ask', { question: 'Can I use spelt?', history: [] }), 403);
    assert.match(await page.locator('#test-banner').textContent(), /session token was out of date/);
    await waitForRequests(stub, 'GET', '/api/me', 2);
    await page.waitForFunction(async () => (await import('/assets/js/core/state.js')).csrf() === 'rotated-token');
    assert.equal(await write(page, '/api/recipes/bread/ask', { question: 'Can I use spelt?', history: [] }), 'ok');
    assert.equal(stub.log.filter((r) => r.method === 'POST' && r.path.endsWith('/ask')).at(-1).headers['x-csrf-token'], 'rotated-token');
  }));
