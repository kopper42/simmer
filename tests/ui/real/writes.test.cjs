'use strict';
// Write flows of the web UI against the REAL server (examples/ui_server.rs): the real
// router, auth gate, write path, Git remote and Postgres index. Failures are injected on the
// server side (/__test/arm), never by faking responses.
const { test, after } = require('node:test');
const { withRealPage, closeBrowser, available, assert } = require('../lib/real-server.cjs');
after(closeBrowser);

const skip = available() ? false : 'dev/cargo.sh not found (set RECIPE_CARGO)';
const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;

async function openEditor(page, ref) {
  await page.evaluate((r) => { location.hash = r ? `#/r/${r}/edit` : '#/new/type'; }, ref);
  await page.getByRole('heading', { name: ref ? 'Edit recipe' : 'New recipe' }).waitFor();
  await page.locator('.preview-box p.muted').filter({ hasText: /^(Preview|Add a title)/ }).first().waitFor({ state: 'attached' });
}
const save = (page) => page.locator('form button[type=submit]').click();
/** The session's CSRF token (GET /api/me; the page shares the context's cookies). */
const csrfOf = async (page) => (await (await page.request.get('/api/me')).json()).csrf;
const getJson = async (page, p) => { const r = await page.request.get(p); return { status: r.status(), body: await r.json().catch(() => null) }; };

test('create: saved and indexed, opened, with an idempotency key', { skip }, () =>
  withRealPage({}, async ({ page, writes }) => {
    await openEditor(page, null);
    await page.fill('input[name=title]', 'Toast');
    await page.fill('input[name=description]', 'Crisp.');
    await page.fill('textarea[name=body]', 'Toast @bread{2%slices} for ~{3%minutes}.');
    await save(page);
    await page.getByRole('heading', { name: 'Toast', level: 1 }).waitFor();
    const [post] = writes;
    assert.equal(post.status, 201);
    assert.match(post.headers['idempotency-key'], UUID_RE);
    assert.equal(post.response.operation_id, post.headers['idempotency-key']);
    assert.equal(post.response.outcome, 'saved_indexed');
    assert.equal(post.response.indexable, true);
    const d = await getJson(page, '/api/recipes/toast');
    assert.equal(d.body.description, 'Crisp.');
    assert.equal(d.body.blob_sha, post.response.revision);
  }));

test('edit with a stale revision: 409 revision_mismatch, nothing saved, reload, save again', { skip }, () =>
  withRealPage({ allowHttp: [409] }, async ({ page, server, writes }) => {
    await openEditor(page, 'garlic-pasta');
    // someone edits the file in Forgejo after the form was loaded
    const theirs = (await (await page.request.get('/api/recipes/garlic-pasta/cook')).text()).replace('Grandma', 'Grandpa');
    await server.post('/__test/external', { path: 'garlic-pasta.cook', content: theirs, message: 'edit in Forgejo' });
    await page.fill('input[name=source]', 'Me');
    await save(page);
    const banner = page.locator('.banner', { hasText: 'changed since you opened it' });
    await banner.waitFor();
    assert.equal(writes[0].status, 409);
    assert.equal(writes[0].response.error.reason, 'revision_mismatch');
    assert.match(await banner.textContent(), new RegExp(`now at version ${writes[0].response.error.current_revision.slice(0, 8)}`));
    assert.equal(writes[0].body.expected_revision, writes[0].headers['if-match'].replace(/"/g, ''));
    // the index does not know the external edit yet; the form reloads from the server
    await page.request.post('/api/sync', { headers: { 'x-csrf-token': await csrfOf(page) }, data: {} });
    await banner.getByRole('button', { name: 'Reload current version' }).click();
    await page.getByRole('dialog').getByRole('button', { name: 'Discard and reload' }).click();
    await page.waitForFunction(() => document.querySelector('input[name=source]')?.value === 'Grandpa');
    await page.fill('input[name=source]', 'Me');
    await save(page);
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    const text = await (await page.request.get('/api/recipes/garlic-pasta/cook')).text();
    assert.match(text, /source: Me/);
    assert.match(text, /description: Quick weeknight pasta\./, 'front matter kept');
    assert.match(text, /x-origin: family notebook/);
  }));

test('create over a path that exists in Git (index not caught up): 409 already_exists, not a reload', { skip }, () =>
  withRealPage({ allowHttp: [409] }, async ({ page, server, writes }) => {
    await server.post('/__test/external', { path: 'toast.cook', content: '---\ntitle: Toast\n---\nToast it.\n', message: 'add toast elsewhere' });
    await openEditor(page, null);
    await page.fill('input[name=title]', 'Toast');
    await page.fill('textarea[name=body]', 'Toast @bread{2%slices}.');
    await save(page);
    const banner = page.locator('.banner', { hasText: 'already exists' });
    await banner.waitFor();
    assert.equal(writes[0].response.error.reason, 'already_exists');
    assert.equal(await banner.getByRole('button').count(), 0);
    await page.fill('input[name=slug]', 'toast-2');
    await save(page);
    await page.getByRole('heading', { name: 'Toast', level: 1 }).waitFor();
    assert.equal(writes.at(-1).response.path, 'toast-2.cook');
  }));

test('not_saved (remote refuses the push): retry with the same key succeeds', { skip }, () =>
  withRealPage({ allowHttp: [502] }, async ({ page, server, writes }) => {
    await openEditor(page, 'bread');
    await server.post('/__test/arm', { kind: 'decline' });
    await page.fill('input[name=source]', 'Bakery');
    await save(page);
    const banner = page.locator('.banner', { hasText: 'Not saved:' });
    await banner.waitFor();
    assert.equal(writes[0].response.error.code, 'not_saved');
    await server.post('/__test/disarm');
    await banner.getByRole('button', { name: 'Retry save' }).click();
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    assert.equal(writes.length, 2);
    assert.equal(writes[0].headers['idempotency-key'], writes[1].headers['idempotency-key']);
    assert.equal(writes[1].status, 200);
    assert.match(await page.locator('.meta').textContent(), /Bakery/);
  }));

test('remote_busy (the remote keeps advancing): retryable with the same key', { skip }, () =>
  withRealPage({ allowHttp: [409] }, async ({ page, server, writes }) => {
    await openEditor(page, 'bread');
    await server.post('/__test/arm', { kind: 'busy' });
    await page.fill('input[name=source]', 'Bakery');
    await save(page);
    const banner = page.locator('.banner', { hasText: 'kept changing' });
    await banner.waitFor();
    assert.equal(writes[0].response.error.reason, 'remote_busy');
    await server.post('/__test/disarm');
    await banner.getByRole('button', { name: 'Retry save' }).click();
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    assert.equal(writes[0].headers['idempotency-key'], writes[1].headers['idempotency-key']);
  }));

test('outcome_unknown (remote unreachable): resolved through /api/operations, then retried with the same key', { skip }, () =>
  withRealPage({ allowHttp: [502], timeout: 40000 }, async ({ page, server, writes }) => {
    await openEditor(page, 'bread');
    await server.post('/__test/arm', { kind: 'vanish' });
    await page.fill('input[name=source]', 'Bakery');
    await save(page);
    const banner = page.locator('.banner', { hasText: 'Not known yet' });
    await banner.waitFor();
    assert.equal(writes[0].response.error.code, 'outcome_unknown');
    await server.post('/__test/disarm');
    await banner.getByRole('button', { name: 'Check again / retry' }).click();
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    assert.equal(writes[0].headers['idempotency-key'], writes.at(-1).headers['idempotency-key']);
    assert.match(await page.locator('.meta').textContent(), /Bakery/);
  }));

test('saved_index_pending: says saved, no second create, opens once indexed', { skip }, () =>
  withRealPage({ allowHttp: [404] }, async ({ page, server, writes }) => {
    await server.post('/__test/arm', { kind: 'index' });
    await openEditor(page, null);
    await page.fill('input[name=title]', 'Jam');
    await page.fill('textarea[name=body]', 'Boil @fruit{1%kg}.');
    await save(page);
    await page.locator('.banner.banner-ok', { hasText: 'being indexed' }).waitFor();
    assert.equal(writes[0].response.outcome, 'saved_index_pending');
    assert.equal(await page.locator('form button[type=submit]').isDisabled(), true);
    await server.post('/__test/disarm'); // heals the index and syncs
    await page.getByRole('heading', { name: 'Jam', level: 1 }).waitFor();
    assert.equal(writes.length, 1);
  }));

test('edit a recipe that has a persistent id: the form save keeps the id', { skip }, () =>
  withRealPage({}, async ({ page, writes }) => {
    const csrfToken = await csrfOf(page);
    const n = await page.request.post('/api/recipes/garlic-pasta/normalize-id', { headers: { 'x-csrf-token': csrfToken }, data: {} });
    assert.equal(n.status(), 200);
    const id = (await n.json()).files[0].new_id;
    assert.ok(id);
    assert.match(await (await page.request.get('/api/recipes/garlic-pasta/cook')).text(), new RegExp(`\\nid: ${id}\\n`));
    // the editor sends the whole file with only the changed header lines rewritten; the id line is kept
    await openEditor(page, id);
    await page.fill('input[name=title]', 'Garlic Spaghetti');
    await page.fill('input[name=source]', 'Me');
    await page.fill('textarea[name=body]', 'Boil @spaghetti{250%g}, toss with @garlic{3%cloves}.');
    await save(page);
    await page.getByRole('heading', { name: 'Garlic Spaghetti', level: 1 }).waitFor();
    const put = writes.find((w) => w.method === 'PUT');
    assert.equal(put.status, 200);
    assert.match(put.body.cook, new RegExp(`\\nid: ${id}\\n`), 'the form sent the id line back unchanged');
    assert.equal(put.response.id, id);
    const text = await (await page.request.get('/api/recipes/garlic-pasta/cook')).text();
    assert.match(text, new RegExp(`\\nid: ${id}\\n`));
    assert.match(text, /title: Garlic Spaghetti/);
    assert.match(text, /x-origin: family notebook/, 'front matter kept');
    // the recipe is still addressed by the same id
    assert.equal((await getJson(page, `/api/recipes/${id}`)).body.path, 'garlic-pasta.cook');
  }));
