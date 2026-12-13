'use strict';
// "Connect an AI assistant" (views/mcp-connect.js, docs/MCP.md): the address and the mode for
// everyone the menu shows it to; the token, its Copy and the copy-ready set-up for administrators;
// generating and replacing the token without a restart; a token fixed by the server's settings.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
after(closeBrowser);

async function openDialog(page) {
  await page.locator('#account .menu-button').click();
  await page.getByRole('menuitem', { name: 'Connect an AI assistant' }).click();
  const dlg = page.getByRole('dialog', { name: 'Connect an AI assistant' });
  await dlg.waitFor();
  return dlg;
}
const value = (dlg, label) => dlg.locator(`.mcp-value[data-label="${label}"]`);
const setupText = (dlg, id) => dlg.locator(`.mcp-json[data-setup=${id}]`).textContent();
const admin = (stub = {}) => ({ login: 'alice', stub: { admins: ['alice'], ...stub }, context: { permissions: ['clipboard-read', 'clipboard-write'] } });
const clip = (page) => page.evaluate(() => navigator.clipboard.readText());

test('administrator, read-write, with a token: address, mode line, token with Copy, and three complete set-ups', () =>
  withPage(admin(), async ({ page, stub }) => {
    const dlg = await openDialog(page);
    await value(dlg, 'Access token').waitFor();
    const url = stub.url + '/mcp';
    assert.equal(await value(dlg, 'Server address').textContent(), url);
    assert.equal(await dlg.locator('.mcp-mode').getAttribute('data-mode'), 'read-write');
    assert.equal(await dlg.locator('.mcp-mode').textContent(), 'Read-write: assistants can search, read, add, change and delete recipes here.');
    // the token is masked until Show, and the set-up texts (which carry it) are closed
    assert.doesNotMatch(await dlg.innerText(), /stub-mcp-token/);
    assert.equal(await dlg.locator('details[open]').count(), 0);
    await dlg.getByRole('button', { name: 'Copy access token' }).click();
    assert.equal(await clip(page), 'stub-mcp-token');

    // Claude Code: one command line
    const cmd = `claude mcp add --transport http simmer ${url} --header "Authorization: Bearer stub-mcp-token"`;
    await dlg.locator('summary', { hasText: 'Claude Code' }).click();
    assert.equal(await setupText(dlg, 'claude-code'), cmd);
    await dlg.getByRole('button', { name: 'Copy command' }).click();
    assert.equal(await clip(page), cmd);
    await page.getByRole('status').filter({ hasText: 'Command copied.' }).first().waitFor();

    // the JSON snippet
    await dlg.getByText('Claude Desktop, Cursor and similar').click();
    const cfg = JSON.parse(await setupText(dlg, 'json'));
    assert.deepEqual(cfg, { mcpServers: { simmer: { url, headers: { Authorization: 'Bearer stub-mcp-token' } } } });
    await dlg.getByRole('button', { name: 'Copy configuration' }).click();
    assert.deepEqual(JSON.parse(await clip(page)), cfg);

    // the mcp-remote bridge (plain http needs --allow-http)
    await dlg.getByText('An assistant without HTTP support').click();
    const bridge = JSON.parse(await setupText(dlg, 'bridge'));
    assert.deepEqual(bridge, { mcpServers: { simmer: { command: 'npx', args: ['-y', 'mcp-remote', url, '--allow-http', '--header', 'Authorization: Bearer stub-mcp-token'] } } });
    await dlg.getByRole('button', { name: 'Copy bridge configuration' }).click();
    assert.deepEqual(JSON.parse(await clip(page)), bridge);

    // generated on the server: it can be replaced here
    assert.equal(await dlg.getByRole('button', { name: 'Replace token' }).count(), 1);
    assert.equal(await dlg.getByRole('button', { name: 'Generate a token' }).count(), 0);
  }));

test('administrator, read-only: the mode line says that assistants cannot change anything', () =>
  withPage(admin({ mcpMode: 'read-only' }), async ({ page }) => {
    const dlg = await openDialog(page);
    await value(dlg, 'Access token').waitFor();
    assert.equal(await dlg.locator('.mcp-mode').getAttribute('data-mode'), 'read-only');
    assert.equal(await dlg.locator('.mcp-mode').textContent(), 'Read-only: assistants can search and read the recipes here, and cannot change anything.');
    assert.equal(await dlg.locator('.mcp-json').count(), 3, 'the set-up is the same');
  }));

test('administrator, no token yet: Generate a token makes one, shows it and the set-up, and it can then be replaced', () =>
  withPage(admin({ mcpToken: null }), async ({ page, stub }) => {
    const dlg = await openDialog(page);
    const gen = dlg.getByRole('button', { name: 'Generate a token' });
    await gen.waitFor();
    assert.match(await dlg.locator('.mcp-no-token').textContent(), /no access token yet, so assistants cannot connect\. Generate one/);
    assert.equal(await value(dlg, 'Access token').count(), 0);
    assert.equal(await dlg.locator('.mcp-json').count(), 0, 'nothing to copy without a token');
    assert.equal(await dlg.locator('.mcp-mode').count(), 1, 'the mode is shown all the same');

    await gen.click();
    const [post] = await waitForRequests(stub, 'POST', '/api/mcp/token');
    assert.ok(post.headers['x-csrf-token'], 'a change by a logged-in administrator carries the CSRF token');
    await value(dlg, 'Access token').waitFor();
    const first = stub.opts.mcpToken;
    assert.match(first, /^[A-Za-z0-9_-]{43}$/);
    await page.getByRole('status').filter({ hasText: 'Token generated.' }).first().waitFor();
    assert.match(await setupText(dlg, 'claude-code'), new RegExp(`Bearer ${first}"$`));
    assert.equal(await page.evaluate(() => document.activeElement.closest('.mcp-token') != null), true, 'focus stays in the dialog, at the new token');

    // replace: asks first; Cancel changes nothing
    await dlg.getByRole('button', { name: 'Replace token' }).click();
    const confirm = page.getByRole('dialog', { name: 'Replace the access token?' });
    await confirm.waitFor();
    assert.match(await confirm.textContent(), /The current token stops working at once\./);
    await confirm.getByRole('button', { name: 'Cancel' }).click();
    await confirm.waitFor({ state: 'detached' });
    assert.equal(stub.opts.mcpToken, first);
    assert.equal(stub.log.filter((r) => r.path === '/api/mcp/token/replace').length, 0);

    await dlg.getByRole('button', { name: 'Replace token' }).click();
    await confirm.getByRole('button', { name: 'Replace token' }).click();
    await waitForRequests(stub, 'POST', '/api/mcp/token/replace');
    await page.getByRole('status').filter({ hasText: 'New token made. The old one no longer works.' }).first().waitFor();
    const second = stub.opts.mcpToken;
    assert.notEqual(second, first);
    await dlg.getByRole('button', { name: 'Show' }).click();
    assert.equal(await value(dlg, 'Access token').textContent(), second);
    assert.match(await setupText(dlg, 'claude-code'), new RegExp(`Bearer ${second}"$`));
    assert.doesNotMatch(await dlg.textContent(), new RegExp(first), 'the old token is nowhere in the dialog');
  }));

test('administrator, a token set in the settings: it is shown as fixed, with no button', () =>
  withPage(admin({ mcpTokenFixed: true }), async ({ page }) => {
    const dlg = await openDialog(page);
    await value(dlg, 'Access token').waitFor();
    assert.match(await dlg.locator('.mcp-fixed').textContent(), /set in the server’s settings \(mcp\.token_file or SIMMER_MCP_TOKEN\), so it cannot be replaced here/);
    assert.equal(await dlg.getByRole('button', { name: 'Replace token' }).count(), 0);
    assert.equal(await dlg.getByRole('button', { name: 'Generate a token' }).count(), 0);
    assert.equal(await dlg.locator('.mcp-json').count(), 3, 'the set-up is there with the fixed token');
  }));

test('administrator: when someone else made the token meanwhile (409), the dialog shows what is true now', () =>
  withPage({ ...admin({ mcpToken: null }), allowHttp: [409] }, async ({ page, stub }) => {
    const dlg = await openDialog(page);
    const gen = dlg.getByRole('button', { name: 'Generate a token' });
    await gen.waitFor();
    stub.opts.mcpToken = 'made-by-another-admin';
    await gen.click();
    await value(dlg, 'Access token').waitFor();
    await dlg.getByRole('alert').filter({ hasText: 'has an MCP token already' }).waitFor();
    await dlg.getByRole('button', { name: 'Show' }).click();
    assert.equal(await value(dlg, 'Access token').textContent(), 'made-by-another-admin');
  }));

test('not an administrator: the address and the mode, no token, no buttons, no request for the token', async () => {
  for (const mode of ['read-only', 'read-write']) {
    await withPage({ login: 'alice', stub: { mcpMode: mode } }, async ({ page, stub }) => {
      const dlg = await openDialog(page);
      assert.equal(await value(dlg, 'Server address').textContent(), stub.url + '/mcp');
      assert.equal(await dlg.locator('.mcp-mode').getAttribute('data-mode'), mode);
      assert.equal(await value(dlg, 'Access token').count(), 0);
      assert.match(await dlg.locator('.mcp-note').textContent(), /needs the access token, which only an administrator can see\. Ask one for it\./);
      assert.equal(await dlg.locator('.mcp-json').count(), 0);
      assert.equal(await dlg.getByRole('button', { name: /token/i }).count(), 0);
      assert.equal(stub.log.filter((r) => r.path.startsWith('/api/mcp')).length, 0);
      assert.doesNotMatch(await dlg.textContent(), /stub-mcp-token/);
    });
  }
});

test('not an administrator, no token on the server: told to ask the administrator to generate one', () =>
  withPage({ login: 'alice', stub: { mcpToken: null } }, async ({ page, stub }) => {
    const dlg = await openDialog(page);
    assert.match(await dlg.locator('.mcp-note').textContent(), /no access token yet, so assistants cannot connect\. Ask the administrator to generate one here\./);
    assert.equal(await dlg.getByRole('button', { name: 'Generate a token' }).count(), 0);
    assert.equal(stub.log.filter((r) => r.path.startsWith('/api/mcp')).length, 0);
  }));

test('a user who reaches the admin group (admin = user) is still not shown the token and cannot make one', () =>
  withPage({ login: 'alice', stub: { access: { levels: { admin: 'user' } }, mcpToken: null }, allowHttp: [403] }, async ({ page, stub }) => {
    const dlg = await openDialog(page);
    await waitForRequests(stub, 'GET', '/api/mcp/connection');
    await dlg.locator('.mcp-note').waitFor();
    assert.match(await dlg.locator('.mcp-note').textContent(), /Ask the administrator to generate one here\./);
    assert.equal(await dlg.getByRole('button', { name: 'Generate a token' }).count(), 0);
    // and the server refuses the request itself
    const st = await page.evaluate(async () => {
      const me = await (await fetch('/api/me')).json();
      return (await fetch('/api/mcp/token', { method: 'POST', headers: { 'content-type': 'application/json', 'x-csrf-token': me.csrf }, body: '{}' })).status;
    });
    assert.equal(st, 403);
    assert.equal(stub.opts.mcpToken, null);
  }));
