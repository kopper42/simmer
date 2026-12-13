'use strict';
// Library (views/library.js; #/diagnostics is an alias): sync state, index and
// recipe id diagnostics, download and sessions; the footer line that links here is tested in shell.test.cjs.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
after(closeBrowser);

const ADMIN = { login: 'alice', stub: { admins: ['alice'] } };
const posts = (stub, p) => stub.requests('POST', p).filter((r) => r.path === p);

test('healthy: in sync, the facts, the diagnostics table and the download link', () =>
  withPage({ hash: '#/library' }, async ({ page }) => {
    const sync = page.getByRole('region', { name: 'Sync' });
    await sync.waitFor();
    assert.equal(await page.title(), 'Library · Simmer');
    assert.equal(await sync.locator('.sync-headline').textContent(), 'In sync');
    const facts = await sync.locator('dl').innerText();
    assert.match(facts, /Repository\s+alex\/recipes \(main\)/i);
    assert.match(facts, /Recipes\s+3 recipes, 1 stale/i);
    assert.match(facts, /Last sync\s+\S/i);
    assert.match(facts, /Indexed version\s+d4133c38/i);
    assert.match(facts, /Checks for changes\s+Every 5 minutes/i);
    assert.match(facts, /Simmer version\s+0\.1\.0/i, 'the version moved here from the footer');
    assert.equal(await sync.locator('.banner').count(), 0);
    assert.deepEqual(await page.locator('table.diag th').allTextContents(), ['File', 'Problem', 'Version', 'Since']);
    // the copy of every recipe is "Export backup" now (docs/BACKUP.md; tests/ui/backup.test.cjs)
    const dl = page.getByRole('link', { name: 'Export backup' });
    assert.equal(await dl.getAttribute('href'), '/api/backup/export');
    assert.equal(await dl.getAttribute('download'), '');
    // readable logged out, without the admin controls
    assert.equal(await page.getByRole('region', { name: 'Sessions' }).count(), 0);
  }));

test('recipe id problems (identity_diagnostics) are listed once per finding, each file linked; none, no section', async () => {
  const ID = require('./fixtures/identity-diagnostics.json').identity_diagnostics;
  await withPage({}, async ({ page, stub }) => {
    stub.syncStatus.identity_diagnostics = JSON.parse(JSON.stringify(ID));
    await page.evaluate(() => { location.hash = '#/library'; });
    const sec = page.getByRole('region', { name: 'Recipe id problems' });
    await sec.waitFor();
    const items = sec.locator('li.id-diag');
    assert.equal(await items.count(), 2, 'the conflict (two rows, one per file) is shown once');
    assert.match(await items.nth(0).textContent(), /^ErrorSame id in several files/);
    assert.deepEqual(await items.nth(0).getByRole('link').allTextContents(), ['bread.cook', 'bread-copy.cook']);
    assert.match(await items.nth(0).textContent(), /bread\.cook keeps the id/);
    assert.match(await items.nth(0).locator('.id-diag-msg').textContent(), /is carried by 2 files/);
    assert.match(await items.nth(1).textContent(), /^WarningId cannot be used/);
    await items.nth(1).getByRole('link', { name: 'garlic-pasta.cook' }).click();
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
  });
  await withPage({ hash: '#/library' }, async ({ page }) => {
    await page.getByRole('region', { name: 'Sync' }).waitFor();
    assert.equal(await page.getByRole('region', { name: 'Recipe id problems' }).count(), 0);
  });
});

test('remote unreachable: says so and since when, with the server message', () =>
  withPage({}, async ({ page, stub }) => {
    Object.assign(stub.syncStatus, { remote_reachable: false, remote_error: 'could not resolve host: forge', remote_unreachable_since: '2026-12-05T08:00:00Z' });
    await page.evaluate(() => { location.hash = '#/library'; });
    await page.locator('.sync-headline', { hasText: 'Remote unreachable' }).waitFor();
    const since = await page.evaluate(() => new Date('2026-12-05T08:00:00Z').toLocaleString());
    const b = page.locator('.lib-sync .banner-warn');
    assert.equal(await b.locator('.banner-title').textContent(), `The recipe repository cannot be reached since ${since}.`);
    assert.match(await b.textContent(), /could not resolve host: forge.*Saving, editing and deleting fail/);
    assert.match(await page.locator('.lib-sync dl').innerText(), /Last successful sync/i);
  }));

test('sync status errors are shown with "Try again"', () =>
  withPage({ allowHttp: [503] }, async ({ page, stub }) => {
    stub.override('GET', '/api/sync/status', 503, { error: { code: 'unavailable', message: 'database unavailable' } });
    await page.evaluate(() => { location.hash = '#/library'; });
    await page.locator('main .banner', { hasText: 'database unavailable' }).waitFor();
    // the download stays available
    assert.ok(await page.getByRole('link', { name: 'Export backup' }).isVisible());
    await page.getByRole('button', { name: 'Try again' }).click();
    await page.locator('.sync-headline', { hasText: 'In sync' }).waitFor();
  }));

test('sessions: only admins see them', async () => {
  await withPage({ login: 'alice', hash: '#/library' }, async ({ page }) => {
    await page.getByRole('region', { name: 'Sync' }).waitFor();
    assert.equal(await page.getByRole('region', { name: 'Sessions' }).count(), 0);
  });
  await withPage({ ...ADMIN, hash: '#/library' }, async ({ page }) => {
    await page.getByRole('region', { name: 'Sessions' }).waitFor();
  });
});

test("sessions: revoke one user's sessions after confirming; cancel sends nothing", () =>
  withPage({ ...ADMIN, hash: '#/library' }, async ({ page, stub }) => {
    const sec = page.getByRole('region', { name: 'Sessions' });
    await sec.waitFor();
    // an empty name is caught inline
    await sec.getByRole('button', { name: 'Revoke sessions' }).click();
    await sec.getByText('Enter a user name.').waitFor();
    assert.equal(await sec.getByLabel('User name').getAttribute('aria-invalid'), 'true');
    await sec.getByLabel('User name').fill('Bob');
    await sec.getByRole('button', { name: 'Revoke sessions' }).click();
    const dlg = page.getByRole('dialog', { name: 'Log Bob out everywhere?' });
    await dlg.waitFor();
    assert.match(await dlg.textContent(), /Every session of Bob ends at once, on every device/);
    await dlg.getByRole('button', { name: 'Cancel' }).click();
    await dlg.waitFor({ state: 'detached' });
    assert.equal(posts(stub, '/api/sessions/revoke').length, 0);
    await sec.getByRole('button', { name: 'Revoke sessions' }).click();
    await page.getByRole('dialog').getByRole('button', { name: 'Revoke sessions' }).click();
    await page.locator('#toasts .toast', { hasText: 'Sessions of bob revoked.' }).waitFor();
    const [req] = posts(stub, '/api/sessions/revoke');
    assert.deepEqual(req.body, { uid: 'Bob' });
    assert.ok(req.headers['x-csrf-token']);
    assert.equal(await sec.getByLabel('User name').inputValue(), '');
  }));

test('sessions: revoke all warns that it logs the admin out too, then does', () =>
  withPage({ ...ADMIN, hash: '#/library' }, async ({ page, stub }) => {
    const sec = page.getByRole('region', { name: 'Sessions' });
    await sec.getByRole('button', { name: 'Revoke all sessions' }).click();
    const dlg = page.getByRole('dialog', { name: 'Log everyone out?' });
    await dlg.waitFor();
    assert.match(await dlg.textContent(), /This includes yours: you will be logged out too/);
    // danger: Cancel has the focus, so Enter does not end every session by accident
    assert.equal(await dlg.getByRole('button', { name: 'Cancel' }).evaluate((e) => e === document.activeElement), true);
    await dlg.getByRole('button', { name: 'Log everyone out' }).click();
    await page.locator('#toasts .toast', { hasText: 'All sessions revoked. You are logged out.' }).waitFor();
    await waitForRequests(stub, 'POST', '/api/sessions/revoke-all', 1);
    assert.equal(stub.sessions.size, 0);
    // logged out here: "Log in" in the top bar, the admin controls gone, the page still there
    await page.locator('#account:not([data-user]) .menu-button').waitFor();
    await sec.waitFor({ state: 'detached' });
    assert.ok(await page.getByRole('region', { name: 'Sync' }).isVisible());
  }));
