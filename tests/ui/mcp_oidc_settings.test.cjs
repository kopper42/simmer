'use strict';
// Sign-in with an OIDC provider on the settings page (views/config/panels.js `mcpPanel` and
// `oidcPart`, docs/MCP.md "Sign in with an OIDC provider"): the form of the settings group
// mcp_oidc in the MCP section, saved with the section (PUT /api/settings, applies at once), and
// the Test button, which tries the values in the form before they are saved
// (POST /api/settings/test/oidc with the change a save would send). Not in the setup screen.
// The dialog "Connect an AI assistant" with sign-in is in mcp_connect.test.cjs.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { SETUP_CODE } = require('./lib/stub-server.cjs');
const { TOKEN_OFF_WARNING } = require('./lib/stub-setup.cjs');
const { audit } = require('./lib/a11y.cjs');
after(closeBrowser);

const ACCOUNTS = [{ name: 'admin', password: 'adminpass', role: 'admin' }];
const asAdmin = (stub = {}, more = {}) => ({ login: 'admin', hash: '#/settings/mcp', ...more, stub: { accounts: ACCOUNTS, ...stub } });
const ISSUER = 'https://idp.example.org/application/o/simmer/';
const MCP = 'https://simmer.example.org/mcp';
const FULL = {
  enabled: true, issuer: ISSUER, resource: MCP,
  scope_read: 'simmer:read', scope_write: 'simmer:write', scopes_advertised: ['simmer:read', 'simmer:write'],
  groups_claim: 'groups',
};
const K = (name) => 'mcp.oidc.' + name;
const change = (set = {}, unset = []) => ({ set, unset, secrets: {} });
/** One sign-in of each outcome, newest first, as GET /api/mcp/oidc/recent lists them. */
const EVENTS = [
  { at: '2026-12-17T20:05:00Z', outcome: 'accepted', reason: null, principal: 'oidc:7f3a', name: 'alice', client: 'chat-app', scopes: ['openid', 'profile'], groups: ['simmer-writer'], grant: 'read-write' },
  { at: '2026-12-17T20:04:00Z', outcome: 'accepted', reason: null, principal: 'oidc:9b1c', name: null, client: 'chat-app', scopes: ['openid'], groups: ['simmer-reader'], grant: 'read-only' },
  { at: '2026-12-17T20:03:00Z', outcome: 'no_grant', reason: 'no grant: no matching group', principal: 'oidc:42aa', name: 'bob', client: 'chat-app', scopes: ['openid', 'profile'], groups: ['family', 'Simmer-Writer'], grant: null },
  { at: '2026-12-17T20:02:00Z', outcome: 'refused', reason: 'wrong audience (the token is for: simmer-client)', principal: null, name: null, client: null, scopes: [], groups: null, grant: null },
  { at: '2026-12-17T20:01:02Z', outcome: 'refused', reason: 'the token has expired', principal: null, name: null, client: null, scopes: [], groups: null, grant: null },
];

/** The MCP section, filled. */
async function section(page) {
  const r = page.getByRole('region', { name: 'AI assistants (MCP)', exact: true });
  await r.locator('.cfg-form').waitFor({ state: 'attached' });
  return r;
}
const testButton = (r) => r.getByRole('button', { name: 'Test the sign-in provider' });
const save = (r) => r.getByRole('button', { name: 'Save', exact: true });
const box = (r, name) => r.getByRole('checkbox', { name, exact: true });
const field = (r, name) => r.getByRole('textbox', { name, exact: true });
const SWITCH = 'Let assistants sign in this way';
const SHARED = 'Keep the access token working beside sign-in';
const result = (r) => r.locator('.cfg-oidc .cfg-test-result .banner');
/** The error tied to a control (aria-describedby), as settings_admin.test.cjs reads it. */
const errorOf = (loc) => loc.evaluate((t) => (t.getAttribute('aria-describedby') || '').split(' ').filter(Boolean).map((id) => document.getElementById(id)).filter((n) => n && n.classList.contains('field-error') && !n.hidden).map((n) => n.textContent).join(' '));
const lead = (r) => r.locator('.cfg-oidc > .cfg-lead').textContent();
const leads = (r) => r.locator('.cfg-oidc > .cfg-lead').count();
const tokenNote = (r) => r.locator('.cfg-mcp > .cfg-note').first().textContent();
const rules = (r) => r.locator('.cfg-oidc-rules li').allTextContents();
const puts = (stub) => stub.requests('PUT', '/api/settings');
const hintOf = (r, name) => r.locator(`[data-setting="mcp.oidc.${name}"] .hint`).textContent();
const GROUPS = 'The person\'s groups (recommended)';
const SCOPES = 'The scopes the provider gives the app';
const BOTH = 'Both; the lower of the two counts';
const rule = (r, name) => r.getByRole('radio', { name, exact: true });
const ruleNow = async (r) => {
  for (const name of [GROUPS, SCOPES, BOTH]) if (await rule(r, name).isChecked()) return name;
  return null;
};
const provider = (r) => r.getByRole('combobox', { name: 'Which provider do you use?', exact: true });
const said = (r) => r.locator('.cfg-oidc-provider-said');
const more = (r) => r.locator('.cfg-oidc details', { hasText: 'More sign-in settings' });
async function openMore(r) { if (!(await more(r).evaluate((d) => d.open))) await more(r).locator('summary').click(); }
/** The at+jwt switch, also while "More sign-in settings" is folded. */
const atJwt = (r) => r.locator('input[name="mcp.oidc.require_at_jwt"]');
const recent = (r) => r.locator('.cfg-oidc-recent');

test('sign-in off: the empty switch says so and no line repeats it, the switch hides the fields, and filling in and saving sends exactly what changed', () =>
  withPage(asAdmin(), async ({ page, stub }) => {
    const r = await section(page);
    await r.getByRole('heading', { name: 'Sign in with an OIDC provider Experimental', level: 3, exact: true }).waitFor();
    assert.equal(await r.locator('.cfg-oidc > .cfg-experimental-note').textContent(), 'New and little used so far: expect rough edges, and these settings may still change.');
    assert.equal(await leads(r), 0, 'off: the heading and the empty switch say it, no line besides');
    assert.match(await tokenNote(r), /^An assistant connects with an access token\./);
    assert.equal(await box(r, SWITCH).isChecked(), false);
    assert.equal(await field(r, 'Address of the OIDC provider').isVisible(), false, 'the fields are hidden while sign-in is off');
    assert.equal(await testButton(r).isVisible(), false, 'nothing to test: no issuer in the form and none configured');

    await box(r, SWITCH).check();
    await field(r, 'Address of the OIDC provider').fill(ISSUER);
    assert.equal(await testButton(r).isVisible(), true, 'an issuer in the form can be tested');
    // no public address: the field says that it must be entered
    assert.match(await r.locator('[data-setting="mcp.oidc.resource"] .hint').textContent(), /This server has no public address set, so enter it here\./);
    await field(r, 'Address of /mcp').fill(MCP);
    assert.deepEqual(await rules(r), ['Scopes: none.', 'Groups: off.', 'With neither, nobody can sign in: name a scope or the claim with the groups.']);
    await field(r, 'Claim with the groups').fill('groups');
    assert.deepEqual(await rules(r), ['Scopes: none.', 'Groups, from the claim groups: members of simmer-writer may read and change, members of simmer-reader may read.'], 'the rules follow the form');
    // the group's defaults are in the form
    assert.equal(await field(r, 'Group that may read').inputValue(), 'simmer-reader');
    assert.deepEqual(await audit(page), []);
    await save(r).click();
    await r.locator('.cfg-saved').waitFor();
    assert.equal(await page.getByRole('dialog').count(), 0, 'the shared token stays on: nothing is asked');
    assert.deepEqual(puts(stub).map((x) => x.body), [change({ [K('enabled')]: true, [K('issuer')]: ISSUER, [K('resource')]: MCP, [K('groups_claim')]: 'groups' })]);
    // the server runs with it at once, and the page says so
    assert.equal(stub.oidc().enabled, true);
    assert.equal(await lead(r), `Sign-in is on: assistants can also connect by signing in at ${ISSUER}.`);
    assert.match(await tokenNote(r), /^An assistant connects by signing in \(below\) or with an access token\./);
    assert.equal(await box(r, SWITCH).isChecked(), true);
    assert.equal(await field(r, 'Address of the OIDC provider').inputValue(), ISSUER);
  }));

test('switched on without an issuer: Save and Test say so at the field, and nothing is sent', () =>
  withPage(asAdmin(), async ({ page, stub }) => {
    const r = await section(page);
    await box(r, SWITCH).check();
    await save(r).click();
    const issuer = field(r, 'Address of the OIDC provider');
    assert.equal(await errorOf(issuer), 'Enter the address of the OIDC provider, or switch sign-in off.');
    assert.equal(await issuer.getAttribute('aria-invalid'), 'true');
    assert.equal(await issuer.evaluate((n) => n === document.activeElement), true);
    // with sign-in configured on the server, the Test is offered; here it is not: nothing to test
    assert.equal(await testButton(r).isVisible(), false);
    assert.deepEqual(await audit(page), []);
    assert.equal(puts(stub).length, 0);

    // switched off again, the form saves nothing about sign-in
    await box(r, SWITCH).uncheck();
    await save(r).click();
    await r.locator('.form-error .banner', { hasText: 'Nothing was changed' }).waitFor();
    assert.equal(puts(stub).length, 0);
  }));

test('Test tries the values in the form without saving them, shows the result, and the server asks to wait 10 seconds', () =>
  withPage(asAdmin({ oidc: FULL }), async ({ page, stub }) => {
    const r = await section(page);
    assert.equal(await lead(r), `Sign-in is on: assistants can also connect by signing in at ${ISSUER}.`);
    assert.equal(await field(r, 'Address of the OIDC provider').isVisible(), true);
    assert.deepEqual(await rules(r), [
      'Scopes: simmer:write allows reading and changing; simmer:read allows reading.',
      'Groups, from the claim groups: members of simmer-writer may read and change, members of simmer-reader may read.',
      'An assistant gets the lower of the two.',
    ]);
    assert.equal(await r.locator('.cfg-oidc-http, .cfg-oidc-insecure').count(), 0);
    await field(r, 'Scope for reading').fill('recipes:read');
    assert.match((await rules(r))[0], /recipes:read allows reading/);

    await testButton(r).click();
    await result(r).filter({ hasText: 'The test passed' }).waitFor();
    const [req] = await waitForRequests(stub, 'POST', '/api/settings/test/oidc');
    assert.deepEqual(req.body, change({ [K('scope_read')]: 'recipes:read' }), 'the values in the form, as a save would send them');
    assert.equal(stub.oidcTested[0].scope_read, 'recipes:read', 'the server tried the new value');
    assert.equal(stub.oidc().scope_read, 'simmer:read', 'nothing was saved');
    assert.equal(puts(stub).length, 0);
    assert.match(await result(r).textContent(), /Passed: .*openid-configuration/);
    assert.equal(await result(r).locator('[data-note=server]').count(), 2);
    assert.equal(await r.locator('.cfg-oidc .cfg-untested').isVisible(), false);
    assert.deepEqual(await audit(page), []);

    // a value changed after the test: the result is about other values
    await field(r, 'Scope for reading').fill('recipes:look');
    assert.equal(await r.locator('.cfg-oidc .cfg-untested').isVisible(), true);
    await field(r, 'Scope for reading').fill('recipes:read');
    assert.equal(await r.locator('.cfg-oidc .cfg-untested').isVisible(), false, 'the values tested are back');

    // a second test at once: the server says to wait
    await testButton(r).click();
    await result(r).filter({ hasText: 'The test failed' }).waitFor();
    assert.match(await result(r).textContent(), /wait \d+ seconds and test again/);
  }));

test('Test with a provider that cannot be reached: the test fails and says why', () =>
  withPage(asAdmin({ oidc: FULL }), async ({ page, stub }) => {
    const r = await section(page);
    await field(r, 'Address of the OIDC provider').fill('https://unreachable.example.org/');
    await testButton(r).click();
    await result(r).filter({ hasText: 'The test failed' }).waitFor();
    assert.match(await result(r).textContent(), /Failed: Could not fetch https:\/\/unreachable\.example\.org\/\.well-known\/openid-configuration: cannot reach the server\./);
    assert.match(await result(r).textContent(), /Correct the values above and test again/);
    assert.deepEqual((await waitForRequests(stub, 'POST', '/api/settings/test/oidc'))[0].body, change({ [K('issuer')]: 'https://unreachable.example.org/' }));
  }));

test('sign-in configured but off: the Test is offered and tries the saved settings with the switch as the form has it', () =>
  withPage(asAdmin({ oidc: { ...FULL, enabled: false } }), async ({ page, stub }) => {
    const r = await section(page);
    assert.equal(await leads(r), 0, 'off: the heading and the empty switch say it, no line besides');
    assert.equal(await field(r, 'Address of the OIDC provider').isVisible(), false);
    await testButton(r).click();
    await result(r).filter({ hasText: 'The test passed' }).waitFor();
    assert.deepEqual((await waitForRequests(stub, 'POST', '/api/settings/test/oidc'))[0].body, change(), 'nothing changed: the settings in use');
  }));

test('what the server refuses is said at the field it names, for Save and for Test', () =>
  withPage(asAdmin({}, { allowHttp: [422] }), async ({ page, stub }) => {
    const r = await section(page);
    await box(r, SWITCH).check();
    await field(r, 'Address of the OIDC provider').fill(ISSUER);
    await field(r, 'Claim with the groups').fill('groups');
    // no address of /mcp and no public address: the server refuses
    await save(r).click();
    const resource = field(r, 'Address of /mcp');
    await page.waitForFunction(() => document.querySelector('[data-setting="mcp.oidc.resource"] input')?.getAttribute('aria-invalid') === 'true');
    assert.match(await errorOf(resource), /mcp\.oidc\.resource is not set/i);
    assert.equal(stub.oidc().enabled, false, 'nothing was saved');
    assert.deepEqual(await audit(page), []);

    // the Test gets the same answer, and says it at the same field instead of a report
    await resource.fill('x');
    await resource.fill('');
    await testButton(r).click();
    await page.waitForFunction(() => document.querySelector('[data-setting="mcp.oidc.resource"] input')?.getAttribute('aria-invalid') === 'true');
    assert.match(await errorOf(resource), /mcp\.oidc\.resource is not set/i);
    assert.equal(await result(r).count(), 0);

    // an issuer that is not an address
    await resource.fill(MCP);
    await field(r, 'Address of the OIDC provider').fill('idp.example.org');
    await save(r).click();
    const issuer = field(r, 'Address of the OIDC provider');
    await page.waitForFunction(() => document.querySelector('[data-setting="mcp.oidc.issuer"] input')?.getAttribute('aria-invalid') === 'true');
    assert.match(await errorOf(issuer), /is not an address/);
  }));

test('a setting fixed by the environment is shown as fixed and never sent', () =>
  withPage(asAdmin({ oidc: { enabled: true, resource: MCP, groups_claim: 'groups' }, settings: { fixed: { [K('issuer')]: { value: ISSUER, variable: 'SIMMER_MCP_OIDC_ISSUER' } } } }), async ({ page, stub }) => {
    const r = await section(page);
    const fixed = r.locator('[data-setting="mcp.oidc.issuer"]');
    assert.equal(await fixed.getAttribute('data-fixed'), 'true');
    assert.match(await fixed.textContent(), new RegExp(`${ISSUER.replace(/[.\/]/g, '\\$&')}.*Set by the environment \\(SIMMER_MCP_OIDC_ISSUER\\)`));
    assert.equal(await field(r, 'Address of the OIDC provider').count(), 0);
    await field(r, 'Claim with the groups').fill('roles');
    await testButton(r).click();
    await result(r).filter({ hasText: 'The test passed' }).waitFor();
    assert.deepEqual((await waitForRequests(stub, 'POST', '/api/settings/test/oidc'))[0].body, change({ [K('groups_claim')]: 'roles' }));
    await save(r).click();
    await r.locator('.cfg-saved').waitFor();
    assert.deepEqual(puts(stub).map((x) => x.body), [change({ [K('groups_claim')]: 'roles' })]);
  }));

test('the shared token switched off without a passed test: Save asks first; "Go back" saves nothing, "Save anyway" saves', () =>
  withPage(asAdmin({ oidc: FULL }), async ({ page, stub }) => {
    const r = await section(page);
    assert.match(await tokenNote(r), /^An assistant connects by signing in \(below\) or with an access token\. .* A token exists\.$/);
    await box(r, SHARED).uncheck();
    await save(r).click();
    const d = page.getByRole('dialog', { name: 'Switch the access token off without a test?' });
    await d.waitFor();
    assert.match(await d.textContent(), /Assistants that connect with the access token will stop working\. The sign-in provider has not been tested with these settings/);
    await d.getByRole('button', { name: 'Go back' }).click();
    await d.waitFor({ state: 'detached' });
    assert.equal(puts(stub).length, 0);
    assert.equal(await box(r, SHARED).isChecked(), false, 'the form is as it was');

    await save(r).click();
    await d.getByRole('button', { name: 'Save anyway' }).click();
    const saved = r.locator('.cfg-saved');
    await saved.waitFor();
    assert.deepEqual(puts(stub).map((x) => x.body), [change({ [K('shared_token')]: false })]);
    assert.equal(stub.mcpTokenOff(), true);
    // the page follows the running state, and the server's note is among the notes of the save
    assert.equal(await tokenNote(r), 'Assistants connect only by signing in: the shared access token is switched off on this server (mcp.oidc.shared_token).');
    assert.equal(await lead(r), `Sign-in is on: assistants connect by signing in at ${ISSUER}. The access token is switched off.`);
    await saved.locator('summary').click();
    const said = await saved.locator('.cfg-warnings li').allTextContents();
    assert.ok(said.some((w) => w.includes(TOKEN_OFF_WARNING.slice(1, 60))), said.join(' | '));
  }));

test('the shared token switched off after a passed test of these values: saved without asking', () =>
  withPage(asAdmin({ oidc: FULL }), async ({ page, stub }) => {
    const r = await section(page);
    await box(r, SHARED).uncheck();
    await testButton(r).click();
    await result(r).filter({ hasText: 'The test passed' }).waitFor();
    assert.deepEqual((await waitForRequests(stub, 'POST', '/api/settings/test/oidc'))[0].body, change({ [K('shared_token')]: false }));
    await save(r).click();
    await r.locator('.cfg-saved').waitFor();
    assert.equal(await page.getByRole('dialog').count(), 0);
    assert.deepEqual(puts(stub).map((x) => x.body), [change({ [K('shared_token')]: false })]);
  }));

test('switching sign-in on with the shared token off asks too; a failed test does not count as tested', () =>
  withPage(asAdmin({ oidc: { ...FULL, enabled: false, issuer: 'https://unreachable.example.org/' } }), async ({ page, stub }) => {
    const r = await section(page);
    await box(r, SWITCH).check();
    await box(r, SHARED).uncheck();
    await testButton(r).click();
    await result(r).filter({ hasText: 'The test failed' }).waitFor();
    await save(r).click();
    const d = page.getByRole('dialog', { name: 'Switch the access token off without a test?' });
    await d.getByRole('button', { name: 'Save anyway' }).click();
    await r.locator('.cfg-saved').waitFor();
    assert.deepEqual(puts(stub).map((x) => x.body), [change({ [K('enabled')]: true, [K('shared_token')]: false })]);
  }));

test('the shared token already off: saving another change asks nothing; HTTPS waived and an insecure provider are said', () =>
  withPage(asAdmin({ oidc: { ...FULL, shared_token: false, require_https: false, allow_insecure_provider: true } }), async ({ page, stub }) => {
    const r = await section(page);
    assert.match(await r.locator('.cfg-oidc-http').textContent(), /sign-in tokens travel unencrypted/);
    assert.match(await r.locator('.cfg-oidc-insecure').textContent(), /plain HTTP \(mcp\.oidc\.allow_insecure_provider\)/);
    assert.match(await r.locator('.cfg-oidc').textContent(), /A few further settings are changed in the config file and apply after a restart; they are listed under “Other settings”\. The documentation explains them: docs\/MCP\.md, section “Sign in with an OIDC provider”\./);
    assert.doesNotMatch(await r.textContent(), /A token exists|No token exists yet|connects with an access token/);
    assert.deepEqual(await audit(page), []);
    await field(r, 'Claim with the name for the history').fill('preferred_username');
    await save(r).click();
    await r.locator('.cfg-saved').waitFor();
    assert.equal(await page.getByRole('dialog').count(), 0);
    assert.deepEqual(puts(stub).map((x) => x.body), [change({ [K('username_claim')]: 'preferred_username' })]);
  }));

test('More sign-in settings: audience, certificate file and at+jwt; an emptied value saved in the config file is taken out', () =>
  withPage(asAdmin({ oidc: { ...FULL, audience: ['simmer-client'] } }), async ({ page, stub }) => {
    const r = await section(page);
    const more = r.locator('.cfg-oidc details', { hasText: 'More sign-in settings' });
    assert.equal(await more.evaluate((d) => d.open), true, 'open: a value is set there');
    await more.getByRole('textbox', { name: 'Audiences a token may carry' }).fill('');
    await more.getByRole('textbox', { name: 'Certificate file of the provider' }).fill('/etc/simmer/idp-ca.pem');
    await more.getByRole('checkbox', { name: 'Accept only tokens marked as access tokens (at+jwt)' }).check();
    await save(r).click();
    await r.locator('.cfg-saved').waitFor();
    assert.deepEqual(puts(stub).map((x) => x.body), [change({ [K('tls_ca')]: '/etc/simmer/idp-ca.pem', [K('require_at_jwt')]: true }, [K('audience')])]);
    assert.deepEqual(stub.oidc().audience, [MCP], 'unset: the address of /mcp');
  }));

test('the empty fields show an example, worded so that it is not taken for a value', () =>
  withPage(asAdmin(), async ({ page, stub }) => {
    const r = await section(page);
    await box(r, SWITCH).check();
    const shown = async (name) => {
      const f = field(r, name);
      assert.equal(await f.inputValue(), '', `${name} is empty`);
      return f.getAttribute('placeholder');
    };
    assert.equal(await shown('Claim with the groups'), 'Example: groups');
    assert.equal(await shown('Claim with the name for the history'), 'Example: preferred_username');
    // the scope names are shown with the answer that uses them
    await rule(r, SCOPES).check();
    assert.equal(await shown('Scope for reading'), 'Example: simmer:read');
    assert.equal(await shown('Scope for reading and changing'), 'Example: simmer:write');
    await openMore(r);
    assert.equal(await shown('Scopes assistants ask for'), 'Example: simmer:read simmer:write offline_access groups profile');
    assert.match(await hintOf(r, 'scopes_advertised'), /Empty: none are named, so assistants are told no scopes\./);
    assert.equal(await shown('Certificate file of the provider'), 'Example: /data/ca.pem');
    assert.deepEqual(puts(stub).length, 0);
  }));

test('the address of /mcp left empty: the public address with /mcp is shown', () =>
  withPage(asAdmin({ settings: { file: { 'server.public_origin': 'https://recipes.example.org' } } }), async ({ page }) => {
    const r = await section(page);
    await box(r, SWITCH).check();
    const resource = field(r, 'Address of /mcp');
    assert.equal(await resource.getAttribute('placeholder'), 'https://recipes.example.org/mcp');
    assert.match(await r.locator('[data-setting="mcp.oidc.resource"] .hint').textContent(), /Empty: https:\/\/recipes\.example\.org\/mcp, the server's public address with \/mcp\./);
  }));

test('a phone: the form fits 360 pixels without sideways scrolling', () =>
  withPage(asAdmin({ oidc: { ...FULL, require_https: false, provider: 'keycloak' }, oidcRecent: EVENTS }, { viewport: { width: 360, height: 740 } }), async ({ page }) => {
    const r = await section(page);
    await openMore(r);
    await recent(r).locator('.cfg-oidc-event').first().waitFor();
    await testButton(r).click();
    await result(r).waitFor();
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    assert.ok(overflow <= 0, `no sideways scrolling (${overflow}px)`);
  }));

test('the provider choice: the set-up list and the example follow it; choosing one sets at+jwt and fills the empty claims, and says so', () =>
  withPage(asAdmin(), async ({ page, stub }) => {
    const r = await section(page);
    await box(r, SWITCH).check();
    assert.deepEqual(await provider(r).locator('option').allTextContents(), ['Authelia', 'Authentik', 'Keycloak', 'Pocket ID', 'Another provider']);
    assert.equal(await provider(r).inputValue(), '', 'nothing chosen yet: another provider');
    assert.equal(await r.locator('.cfg-oidc-setup').isVisible(), false);
    assert.equal(await field(r, 'Address of the OIDC provider').getAttribute('placeholder'), 'https://auth.example.org/');
    assert.equal(await said(r).textContent(), '');

    await provider(r).selectOption('authelia');
    assert.equal(await atJwt(r).isChecked(), true, 'Authelia marks its tokens as at+jwt');
    assert.equal(await field(r, 'Claim with the name for the history').inputValue(), 'preferred_username');
    assert.equal(await field(r, 'Claim with the groups').inputValue(), 'groups', 'the group rule counts and its claim was empty');
    assert.equal(await said(r).textContent(), 'Set for Authelia: “Accept only tokens marked as access tokens” is on, because Authelia marks its tokens that way; the name for the history comes from the claim preferred_username; the groups come from the claim groups. Nothing else was changed.');

    await field(r, 'Claim with the name for the history').fill('email');
    await provider(r).selectOption('keycloak');
    const setup = r.locator('.cfg-oidc-setup');
    assert.equal(await setup.locator('.cfg-oidc-setup-head').textContent(), 'Set up at Keycloak:');
    assert.deepEqual(await setup.locator('li').allTextContents(), [
      'Add an Audience mapper to the client, with the address of /mcp as a custom audience.',
      'Add a Group Membership mapper to the client: claim name groups, full group path off.',
    ]);
    assert.equal(await field(r, 'Address of the OIDC provider').getAttribute('placeholder'), 'Example: https://auth.example.org/realms/home');
    assert.match(await hintOf(r, 'issuer'), /^The address of the realm, without a slash at the end\./);
    assert.equal(await atJwt(r).isChecked(), false, 'Keycloak does not');
    assert.equal(await field(r, 'Claim with the name for the history').inputValue(), 'email', 'a claim that was filled in stays');
    assert.equal(await said(r).textContent(), 'Set for Keycloak: “Accept only tokens marked as access tokens” is off, because Keycloak does not mark its tokens that way. Nothing else was changed.');
    // an empty "Scopes assistants ask for": the provider's scopes, and Keycloak's warning
    assert.match(await hintOf(r, 'scopes_advertised'), /Empty: the scopes of Keycloak \(openid and profile\)\. Keycloak refuses a sign-in that asks for a scope it does not know\./);
    assert.deepEqual(await audit(page), []);

    await field(r, 'Address of the OIDC provider').fill('https://auth.example.org/realms/home');
    await field(r, 'Address of /mcp').fill(MCP);
    await save(r).click();
    await r.locator('.cfg-saved').waitFor();
    assert.deepEqual(puts(stub).map((x) => x.body), [change({ [K('enabled')]: true, [K('provider')]: 'keycloak', [K('issuer')]: 'https://auth.example.org/realms/home', [K('resource')]: MCP, [K('groups_claim')]: 'groups', [K('username_claim')]: 'email' })]);
    assert.equal(stub.oidc().provider, 'keycloak');
    assert.deepEqual(stub.oidc().scopes_advertised, ['openid', 'profile'], 'the server works out the advertised scopes');

    // the page drawn again with the provider saved: nothing is filled in by itself
    assert.equal(await provider(r).inputValue(), 'keycloak');
    assert.equal(await said(r).textContent(), '');
    assert.equal(await r.locator('.cfg-oidc-setup').isVisible(), true);
    await provider(r).selectOption('');
    assert.equal(await r.locator('.cfg-oidc-setup').isVisible(), false);
    assert.equal(await said(r).textContent(), '');
    assert.equal(await field(r, 'Address of the OIDC provider').getAttribute('placeholder'), 'https://auth.example.org/');
  }));

test('a saved provider is not applied again when the page loads', () =>
  withPage(asAdmin({ oidc: { ...FULL, provider: 'authelia' } }), async ({ page, stub }) => {
    const r = await section(page);
    assert.equal(await provider(r).inputValue(), 'authelia');
    assert.equal(await atJwt(r).isChecked(), false, 'the saved value, not Authelia\'s');
    assert.equal(await field(r, 'Claim with the name for the history').inputValue(), '');
    await save(r).click();
    await r.locator('.form-error .banner', { hasText: 'Nothing was changed' }).waitFor();
    assert.equal(puts(stub).length, 0);
  }));

test('the audience field: in the main part for Authentik, with its own hint, and under "More" for Keycloak', () =>
  withPage(asAdmin({ oidc: { ...FULL, scopes_advertised: [] } }), async ({ page }) => {
    const r = await section(page);
    const aud = r.locator('[data-setting="mcp.oidc.audience"]');
    const inMore = () => aud.evaluate((n) => !!n.closest('details'));
    assert.equal(await inMore(), true, 'another provider: under "More"');
    assert.equal(await more(r).evaluate((d) => d.open), false, 'nothing set there');
    await provider(r).selectOption('authentik');
    assert.equal(await inMore(), false);
    assert.equal(await aud.isVisible(), true, 'seen without opening "More"');
    assert.match(await hintOf(r, 'audience'), /^For Authentik this is the Client ID of the application made for assistants, because Authentik puts that into its tokens instead of the address of \/mcp\./);
    // it comes right after the address of /mcp
    assert.equal(await aud.evaluate((n) => n.previousElementSibling.dataset.setting), 'mcp.oidc.resource');
    assert.deepEqual(await audit(page), []);
    await provider(r).selectOption('keycloak');
    assert.equal(await inMore(), true);
    assert.match(await hintOf(r, 'audience'), /^What the provider puts into a token's audience \(aud\)\. Empty: the address of \/mcp\./);
    assert.equal(await aud.evaluate((n) => n.previousElementSibling.dataset.setting), 'mcp.oidc.scopes_advertised');
    // the scope names of the rule come before the provider's scopes in the hint
    assert.match(await hintOf(r, 'scopes_advertised'), /Empty: the scope names above \(simmer:read and simmer:write\), then the scopes of Keycloak \(openid and profile\)\./);
  }));

test('who decides: each answer shows its fields; choosing groups empties the scope names, a save removes them, and choosing back restores them', () =>
  withPage(asAdmin({ oidc: FULL }), async ({ page, stub }) => {
    const r = await section(page);
    const visible = async () => {
      const out = [];
      for (const name of ['Claim with the groups', 'Group that may read', 'Group that may read and change', 'Scope for reading', 'Scope for reading and changing']) if (await field(r, name).isVisible()) out.push(name);
      return out;
    };
    const ALL = ['Claim with the groups', 'Group that may read', 'Group that may read and change', 'Scope for reading', 'Scope for reading and changing'];
    assert.equal(await ruleNow(r), BOTH, 'scope names and a groups claim: both');
    assert.deepEqual(await visible(), ALL);
    assert.match(await r.locator('.cfg-oidc-group').textContent(), /"What may AI assistants do\?" above stays the upper limit\./);
    assert.deepEqual(await audit(page), []);

    await rule(r, SCOPES).check();
    assert.deepEqual(await visible(), ['Scope for reading', 'Scope for reading and changing']);
    assert.deepEqual(await rules(r), ['Scopes: simmer:write allows reading and changing; simmer:read allows reading.', 'Groups: off.']);
    await rule(r, GROUPS).check();
    assert.deepEqual(await visible(), ['Claim with the groups', 'Group that may read', 'Group that may read and change']);
    assert.equal(await field(r, 'Claim with the groups').inputValue(), 'groups', 'restored');
    assert.equal(await field(r, 'Group that may read').inputValue(), 'simmer-reader', 'restored');
    await rule(r, BOTH).check();
    assert.deepEqual(await visible(), ALL);
    assert.equal(await field(r, 'Scope for reading').inputValue(), 'simmer:read', 'what was typed comes back');
    assert.equal(await field(r, 'Scope for reading and changing').inputValue(), 'simmer:write');

    await rule(r, GROUPS).check();
    assert.deepEqual(await rules(r), ['Scopes: none.', 'Groups, from the claim groups: members of simmer-writer may read and change, members of simmer-reader may read.']);
    await save(r).click();
    await r.locator('.cfg-saved').waitFor();
    assert.deepEqual(puts(stub).map((x) => x.body), [change({}, [K('scope_read'), K('scope_write')])]);
    assert.equal(stub.oidc().scope_read, null);
    assert.equal(await ruleNow(r), GROUPS, 'drawn again from the saved values');
  }));

test('who decides: choosing groups fills an empty groups claim, from the provider or with groups', () =>
  withPage(asAdmin({ oidc: { enabled: true, issuer: ISSUER, resource: MCP, scope_read: 'simmer:read' } }), async ({ page }) => {
    const r = await section(page);
    assert.equal(await ruleNow(r), SCOPES);
    assert.equal(await field(r, 'Claim with the groups').isVisible(), false);
    await rule(r, BOTH).check();
    assert.equal(await field(r, 'Claim with the groups').inputValue(), 'groups');
    assert.equal(await field(r, 'Scope for reading').inputValue(), 'simmer:read', 'kept');
  }));

test('who decides: the answer is read from the saved values', async () => {
  const cases = [
    [{ groups_claim: 'groups' }, GROUPS],
    [{ scope_write: 'simmer:write' }, SCOPES],
    [{ scope_read: 'simmer:read', groups_claim: 'roles' }, BOTH],
    [{}, GROUPS],
  ];
  for (const [values, want] of cases) {
    await withPage(asAdmin({ oidc: { enabled: false, issuer: ISSUER, resource: MCP, ...values } }), async ({ page }) => {
      const r = await section(page);
      await box(r, SWITCH).check();
      assert.equal(await ruleNow(r), want, JSON.stringify(values));
    });
  }
});

test('recent sign-ins: one entry per sign-in, in words, with advice for a known reason; Refresh loads them again', () =>
  withPage(asAdmin({ oidc: FULL, oidcRecent: EVENTS.slice() }), async ({ page, stub }) => {
    const r = await section(page);
    const block = recent(r);
    await block.locator('.cfg-oidc-event').first().waitFor();
    assert.equal(await r.getByRole('heading', { name: 'Recent sign-ins', level: 4 }).count(), 1);
    // under the Test
    assert.equal(await block.evaluate((n) => n.previousElementSibling.classList.contains('cfg-oidc-test')), true);
    const items = block.locator('.cfg-oidc-event');
    assert.deepEqual(await items.evaluateAll((ns) => ns.map((n) => n.dataset.outcome)), ['accepted', 'accepted', 'no_grant', 'refused', 'refused']);
    const what = await block.locator('.cfg-oidc-what').allTextContents();
    assert.deepEqual(what, [
      'alice signed in and may read and change recipes.',
      'oidc:9b1c signed in and may read recipes.',
      'bob signed in, but was given no rights. The token carried the groups family and Simmer-Writer and the scopes openid and profile.',
      'Refused: wrong audience (the token is for: simmer-client).',
      'Refused: the token has expired.',
    ]);
    // the time as the page shows dates and times
    const shown = await page.evaluate(() => new Date('2026-12-17T20:05:00Z').toLocaleString());
    assert.equal(await items.nth(0).locator('time').textContent(), shown);
    assert.equal(await items.nth(0).locator('time').getAttribute('datetime'), '2026-12-17T20:05:00Z');
    assert.equal(await items.nth(0).locator('.cfg-oidc-advice').count(), 0);
    assert.equal(await items.nth(2).locator('.cfg-oidc-advice').textContent(), 'The token carried the groups family and Simmer-Writer. Simmer looks in the claim groups for simmer-writer or simmer-reader, compared exactly, capitals included.');
    assert.equal(await items.nth(3).locator('.cfg-oidc-advice').textContent(), 'The token is for simmer-client, and this server accepts https://simmer.example.org/mcp. Put the token\'s audience into “Audiences a token may carry”, or make the provider issue tokens for the address of /mcp.');
    assert.equal(await items.nth(4).locator('.cfg-oidc-advice').count(), 0, 'an unknown reason has no advice');
    assert.deepEqual(await audit(page), []);

    stub.opts.oidcRecent = [];
    const before = stub.requests('GET', '/api/mcp/oidc/recent').length;
    await block.getByRole('button', { name: 'Refresh' }).click();
    await block.locator('.cfg-oidc-none').waitFor();
    assert.equal(await block.locator('.cfg-oidc-none').textContent(), 'No assistant has tried to sign in since these settings were saved or the server started.');
    assert.equal(stub.requests('GET', '/api/mcp/oidc/recent').length, before + 1);
    assert.equal(await block.locator('.cfg-oidc-event').count(), 0);
  }));

test('recent sign-ins: text from the server is put in as text, and the other reasons get their advice', () =>
  withPage(asAdmin({ oidc: { ...FULL, scope_write: null }, oidcRecent: [
    { at: '2026-12-17T20:09:00Z', outcome: 'refused', reason: 'typ is not at+jwt (require_at_jwt is on)', groups: null, scopes: [] },
    { at: '2026-12-17T20:08:00Z', outcome: 'no_grant', reason: 'no grant: no matching scope', name: '<b>eve</b>', groups: null, scopes: [] },
    { at: '2026-12-17T20:07:00Z', outcome: 'refused', reason: 'not marked as an access token (no at+jwt type and no scope claim): an ID token?' },
    { at: '2026-12-17T20:06:00Z', outcome: 'refused', reason: 'wrong issuer' },
    { at: '2026-12-17T20:05:00Z', outcome: 'refused', reason: 'not a JWT' },
    { at: '2026-12-17T20:04:00Z', outcome: 'refused', reason: 'alg none and HMAC are never accepted' },
    { at: '2026-12-17T20:03:00Z', outcome: 'refused', reason: 'wrong audience' },
  ] }), async ({ page }) => {
    const r = await section(page);
    const block = recent(r);
    await block.locator('.cfg-oidc-event').first().waitFor();
    const advice = await block.locator('.cfg-oidc-event').evaluateAll((ns) => ns.map((n) => (n.querySelector('.cfg-oidc-advice') || {}).textContent || null));
    assert.deepEqual(advice, [
      'The provider does not mark its tokens as at+jwt. Switch “Accept only tokens marked as access tokens” off, under “More sign-in settings”.',
      'The token carried no scopes. Simmer looks in the claim scope for simmer:read, compared exactly, capitals included.',
      'The assistant sent an ID token, or a token without a scope claim. Simmer takes access tokens only.',
      'The token names another issuer than the address of the provider above. The two must be equal to the letter, a slash at the end included.',
      'The provider issues opaque tokens. Simmer needs JWT access tokens.',
      'The provider signs with a shared secret. Choose a signing key at the provider.',
      'The token is for another audience, and this server accepts https://simmer.example.org/mcp. Put the token\'s audience into “Audiences a token may carry”, or make the provider issue tokens for the address of /mcp.',
    ]);
    assert.equal(await block.locator('b').count(), 0, 'no HTML from the server');
    assert.match(await block.locator('.cfg-oidc-what').nth(1).textContent(), /^<b>eve<\/b> signed in, but was given no rights\. The token carried no groups and no scopes\.$/);
  }));

test('recent sign-ins: not shown while sign-in is off on the server; a failed load says so in the block', () =>
  withPage(asAdmin({ oidc: { ...FULL, enabled: false } }, { allowHttp: [500] }), async ({ page, stub }) => {
    let r = await section(page);
    assert.equal(await recent(r).count(), 0);
    assert.equal(stub.requests('GET', '/api/mcp/oidc/recent').length, 0);
    await page.route('**/api/mcp/oidc/recent', (route) => route.fulfill({ status: 500, json: { error: { code: 'internal', message: 'something broke' } } }));
    await box(r, SWITCH).check();
    await save(r).click();
    await r.locator('.cfg-saved').waitFor();
    r = await section(page);
    await recent(r).locator('.cfg-oidc-recent-error').waitFor();
    assert.equal(await recent(r).locator('.cfg-oidc-recent-error').textContent(), 'The recent sign-ins could not be loaded: Something broke.');
    assert.equal(await recent(r).isVisible(), true);
  }));

test('a server without the recent sign-ins (404): the block is hidden, the rest works', () =>
  withPage(asAdmin({ oidc: FULL, oidcRecent: null }, { allowHttp: [404] }), async ({ page, stub }) => {
    const r = await section(page);
    await waitForRequests(stub, 'GET', '/api/mcp/oidc/recent');
    await page.waitForFunction(() => document.querySelector('.cfg-oidc-recent')?.hidden === true);
    assert.equal(await recent(r).isVisible(), false);
    assert.equal(await provider(r).count(), 1, 'the provider choice is there');
    assert.equal(await testButton(r).isVisible(), true);
  }));

test('a server from before the provider table: no provider choice and no recent sign-ins; the form works as before', () =>
  withPage(asAdmin({ oidc: FULL, oidcProviders: null }, { allowHttp: [404] }), async ({ page, stub }) => {
    const r = await section(page);
    assert.equal(await provider(r).count(), 0);
    assert.equal(await r.locator('[data-setting="mcp.oidc.provider"], .cfg-oidc-setup:not([hidden])').count(), 0);
    assert.equal(await field(r, 'Address of the OIDC provider').getAttribute('placeholder'), 'https://auth.example.org/');
    assert.match(await hintOf(r, 'issuer'), /^Exactly the issuer the provider names for itself, a trailing slash included\./);
    assert.equal(await ruleNow(r), BOTH);
    await waitForRequests(stub, 'GET', '/api/mcp/oidc/recent');
    await page.waitForFunction(() => document.querySelector('.cfg-oidc-recent')?.hidden === true);
    assert.deepEqual(await audit(page), []);
    await rule(r, GROUPS).check();
    await save(r).click();
    await r.locator('.cfg-saved').waitFor();
    assert.deepEqual(puts(stub).map((x) => x.body), [change({}, [K('scope_read'), K('scope_write')])]);
  }));

test('a server from before OIDC (no group, no oidc in the state): the MCP section is as before', () =>
  withPage(asAdmin({ oidc: null }), async ({ page }) => {
    const r = await section(page);
    assert.equal(await r.locator('.cfg-mcp > .cfg-note').first().textContent(), 'An assistant connects with an access token. Simmer makes the token when this is switched on. An administrator finds it, with set-up to copy, in the menu under "Connect an AI assistant". A token exists.');
    assert.equal(await r.locator('.cfg-oidc').count(), 0);
    assert.equal(await testButton(r).count(), 0);
  }));

test('setup screen: the MCP step shows nothing about sign-in, even when the state carries it', () =>
  withPage({ stub: { setup: {}, oidc: FULL }, allowHttp: [503] }, async ({ page }) => {
    await page.route('**/api/setup/state', async (route) => {
      const res = await route.fetch();
      const body = await res.json();
      assert.ok(body.groups.mcp_oidc, 'the group is in the setup state, as on the server');
      body.state = { mcp: { mode: 'read-write', token_set: false, oidc: FULL } };
      await route.fulfill({ response: res, json: body });
    });
    await page.getByRole('textbox', { name: 'Setup code' }).fill(SETUP_CODE);
    await page.getByRole('button', { name: 'Continue', exact: true }).click();
    await page.getByRole('button', { name: 'More options' }).click();
    const step = page.locator('.setup-step:not([hidden])');
    for (let i = 0; i < 12 && (await step.getAttribute('data-step')) !== 'mcp'; i++) {
      if ((await step.getAttribute('data-step')) === 'admin') {
        await step.locator('input[name=admin-password]').fill('a long enough password');
        await step.locator('input[name=admin-password-again]').fill('a long enough password');
      }
      await step.getByRole('button', { name: 'Continue', exact: true }).click();
    }
    assert.equal(await step.getAttribute('data-step'), 'mcp');
    assert.equal(await step.locator('input[name=mcp-mode]').count(), 3);
    assert.equal(await step.locator('.cfg-oidc, [data-setting^="mcp.oidc."]').count(), 0);
    assert.equal(await step.getByRole('button', { name: 'Test the sign-in provider' }).count(), 0);
    assert.doesNotMatch(await step.textContent(), /OIDC|sign in/i);
  }));
