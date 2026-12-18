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

// ---- sign-in with an account (OIDC; docs/MCP.md "Sign in with an OIDC provider") ----------------

const OIDC = { enabled: true, issuer: 'https://idp.example.org/application/o/simmer/', resource: 'https://simmer.example.org/mcp' };
const TOKEN_OFF = { ...OIDC, shared_token: false };
const headings = (dlg) => dlg.locator('h3').allTextContents();

test('OIDC off (as a new server says it): the dialog is the same as before, with no sign-in section', async () => {
  for (const o of [{}, null]) {
    await withPage(admin(o === null ? { oidc: null } : {}), async ({ page }) => {
      const dlg = await openDialog(page);
      await value(dlg, 'Access token').waitFor();
      assert.equal(await dlg.locator('.mcp-signin').count(), 0);
      assert.equal(await dlg.locator('.mcp-with-token').count(), 0);
      assert.deepEqual(await headings(dlg), ['Set up your assistant']);
      assert.doesNotMatch(await dlg.textContent(), /sign in|At most/i);
      assert.equal(await dlg.locator('.mcp-mode').textContent(), 'Read-write: assistants can search, read, add, change and delete recipes here.');
    });
  }
});

test('administrator, OIDC on with the shared token: the sign-in section, the upper limit, then the token under its own heading', () =>
  withPage(admin({ oidc: OIDC }), async ({ page }) => {
    const dlg = await openDialog(page);
    await value(dlg, 'Access token').waitFor();
    assert.deepEqual(await headings(dlg), ['Sign in with your account', 'With the access token']);
    assert.deepEqual(await dlg.locator('h4').allTextContents(), ['Set up your assistant']);
    const signIn = dlg.getByRole('region', { name: 'Sign in with your account' });
    assert.equal(await value(signIn, 'Server address').textContent(), 'https://simmer.example.org/mcp', 'the configured address of /mcp');
    assert.equal(await signIn.locator('.mcp-mode').textContent(), 'At most read-write: what an assistant may do also depends on the account that signs in.');
    assert.equal(await signIn.locator('.mcp-provider').textContent(), 'Your assistant sends you to sign in at idp.example.org.');
    assert.match(await signIn.locator('.mcp-client-note').textContent(), /client ID and a client secret\. These come from the sign-in provider, not from Simmer, which does not know them\./);
    // the steps in Home Assistant: closed until opened, with this server's address and the provider's name
    const ha = signIn.locator('details', { has: page.locator('summary', { hasText: 'Home Assistant' }) });
    assert.equal(await ha.count(), 1);
    assert.equal(await ha.evaluate((d) => d.open), false, 'closed until asked for');
    await ha.locator('summary').click();
    const steps = await ha.locator('.mcp-steps li').allTextContents();
    assert.equal(steps.length, 4);
    assert.match(steps[0], /“Add integration”, and choose “Model Context Protocol”/);
    assert.equal(steps[1], 'Enter this address: https://simmer.example.org/mcp');
    assert.match(steps[2], /“Set up new credentials”.*client ID and the client secret\. They come from whoever runs idp\.example\.org\./);
    assert.match(steps[3], /^Sign in at idp\.example\.org as the person whose rights the assistant should have/);
    assert.match(await ha.textContent(), /Home Assistant connects only by signing in\./);
    assert.match(await ha.locator('.mcp-docs').textContent(), /docs\/HOME_ASSISTANT\.md/);
    await ha.getByRole('button', { name: 'Copy address' }).click();
    assert.equal(await page.evaluate(() => navigator.clipboard.readText()), 'https://simmer.example.org/mcp');
    assert.doesNotMatch(await signIn.textContent(), /OAuth/);
    // the token part is unchanged, the bearer note with it
    const tok = dlg.getByRole('region', { name: 'With the access token' });
    assert.match(await tok.locator('.mcp-note').textContent(), /recorded as made by the shared “bearer” client/);
    assert.equal(await tok.getByRole('button', { name: 'Replace token' }).count(), 1);
    assert.equal(await tok.locator('.mcp-json').count(), 3);
    await tok.locator('summary', { hasText: 'Claude Code' }).click();
    assert.equal(await setupText(dlg, 'claude-code'), 'claude mcp add --transport http simmer https://simmer.example.org/mcp --header "Authorization: Bearer stub-mcp-token"');
    assert.equal(await signIn.locator('.mcp-note').count(), 0, 'the bearer note is about the token only');
  }));

test('administrator, OIDC on, read-only: the read-only form of the upper limit', () =>
  withPage(admin({ oidc: OIDC, mcpMode: 'read-only' }), async ({ page }) => {
    const dlg = await openDialog(page);
    await value(dlg, 'Access token').waitFor();
    assert.equal(await dlg.locator('.mcp-mode').getAttribute('data-mode'), 'read-only');
    assert.equal(await dlg.locator('.mcp-mode').textContent(), 'At most read-only: assistants can search and read the recipes here, and cannot change anything. Whether they may read also depends on the account that signs in.');
  }));

test('administrator, OIDC on, no token yet: Generate is offered without saying that assistants cannot connect', () =>
  withPage(admin({ oidc: OIDC, mcpToken: null }), async ({ page }) => {
    const dlg = await openDialog(page);
    await dlg.getByRole('button', { name: 'Generate a token' }).waitFor();
    const text = await dlg.locator('.mcp-no-token').textContent();
    assert.match(text, /no access token yet, so only assistants that can sign in can connect/);
    assert.doesNotMatch(await dlg.textContent(), /so assistants cannot connect/);
  }));

test('administrator, the shared token switched off: one line in its place, no token, no buttons, no token set-up', () =>
  withPage({ ...admin({ oidc: TOKEN_OFF }), allowHttp: [409] }, async ({ page, stub }) => {
    const dlg = await openDialog(page);
    await dlg.locator('.mcp-token-off').waitFor();
    assert.equal(await dlg.locator('.mcp-token-off').textContent(), 'The shared access token is switched off on this server, so only assistants that can sign in can connect.');
    assert.deepEqual(await headings(dlg), ['Sign in with your account']);
    assert.equal(await value(dlg, 'Access token').count(), 0);
    assert.equal(await dlg.locator('.mcp-json, .mcp-setups, .mcp-token').count(), 0);
    assert.equal(await dlg.getByRole('button', { name: /token/i }).count(), 0);
    assert.doesNotMatch(await dlg.textContent(), /stub-mcp-token|bearer|Set up your assistant/);
    // and the server refuses to make one
    const st = await page.evaluate(async () => {
      const me = await (await fetch('/api/me')).json();
      return Promise.all(['/api/mcp/token', '/api/mcp/token/replace'].map(async (u) => (await fetch(u, { method: 'POST', headers: { 'content-type': 'application/json', 'x-csrf-token': me.csrf }, body: '{}' })).status));
    });
    assert.deepEqual(st, [409, 409]);
    assert.equal(stub.opts.mcpToken, undefined, 'the stored token is kept');
  }));

test('not an administrator, OIDC on with the shared token: sign-in is offered, and the token is to be asked for', () =>
  withPage({ login: 'alice', stub: { oidc: OIDC } }, async ({ page, stub }) => {
    const dlg = await openDialog(page);
    assert.deepEqual(await headings(dlg), ['Sign in with your account', 'With the access token']);
    assert.equal(await dlg.locator('.mcp-mode').textContent(), 'At most read-write: what an assistant may do also depends on the account that signs in.');
    assert.match(await dlg.locator('.mcp-client-note').textContent(), /Simmer, which does not know them/);
    assert.equal(await dlg.locator('.mcp-note').textContent(), 'Assistants that cannot sign in connect with the access token, which only an administrator can see. Ask one for it.');
    assert.equal(await dlg.getByRole('button', { name: /token/i }).count(), 0);
    // the address and the provider come from the public metadata document, not from the administrators' endpoint
    await dlg.locator('.mcp-provider').waitFor();
    assert.equal(await dlg.locator('.mcp-provider').textContent(), 'Your assistant sends you to sign in at idp.example.org.');
    assert.equal(await value(dlg, 'Server address').textContent(), 'https://simmer.example.org/mcp', 'the configured address of /mcp');
    assert.equal(stub.log.filter((r) => r.path.startsWith('/api/mcp')).length, 0);
  }));

test('not an administrator, OIDC on without a shared token: only sign-in, no word about asking for a token', async () => {
  for (const stub of [{ oidc: TOKEN_OFF }, { oidc: OIDC, mcpToken: null }]) {
    await withPage({ login: 'alice', stub }, async ({ page }) => {
      const dlg = await openDialog(page);
      await dlg.locator('.mcp-signin').waitFor();
      assert.deepEqual(await headings(dlg), ['Sign in with your account']);
      const text = await dlg.textContent();
      assert.doesNotMatch(text, /Ask one for it|Ask the administrator|no access token yet|cannot connect/);
      assert.equal(await dlg.locator('.mcp-note').count(), 0);
    });
  }
});
