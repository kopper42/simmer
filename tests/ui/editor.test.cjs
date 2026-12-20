'use strict';
// Editor: new recipe, live preview and lint errors, edit (front matter preservation), delete,
// and the write-protection contract (revisions, conflicts, idempotency keys, indexing pending).
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { DUMP, WR } = require('./lib/stub-server.cjs');
after(closeBrowser);

const PASTA_SRC = DUMP.detail_pasta.cook_source;
const BREAD_SRC = DUMP.detail_bread.cook_source;
const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
const writes = (stub, method) => stub.log.filter((r) => r.method === method && r.path.startsWith('/api/recipes') && r.path !== '/api/recipes/preview');

async function openEditor(page, ref) {
  await page.evaluate((r) => { location.hash = r ? `#/r/${r}/edit` : '#/new/type'; }, ref);
  await page.getByRole('heading', { name: ref ? 'Edit recipe' : 'New recipe' }).waitFor();
  // wait for the initial preview so later edits are not raced by it
  await page.locator('.preview-box p.muted').filter({ hasText: /^(Preview|Add a title)/ }).first().waitFor({ state: 'attached' });
}
const tagInput = (page) => page.getByRole('combobox', { name: /^Tags/ });
const save = (page) => page.locator('form button[type=submit]').click();

test('new recipe: live preview, lint errors mapped to textarea lines, save', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    await openEditor(page, null);
    await page.fill('input[name=title]', 'Toast');
    await page.fill('input[name=servings]', '4-6 people');
    await page.fill('input[name=description]', 'Crunchy.');
    await tagInput(page).fill('quick');
    await tagInput(page).press('Enter');
    await page.fill('textarea[name=body]', 'Toast @bread{2%slices} for ~{3%minutes}.\n\nServe @butter{10%g on a plate.');
    const err = page.locator('.errors li');
    await err.first().waitFor();
    assert.match(await err.first().textContent(), /^line 3: unclosed/);
    assert.match(await page.locator('.preview-box').textContent(), /Preview \(with warnings\)/);
    assert.match(await page.locator('form .path-info').textContent(), /Will be saved as toast\.cook/);
    // fix it; the preview updates
    await page.fill('textarea[name=body]', 'Toast @bread{2%slices} for ~{3%minutes}.\n\nServe @butter{10%g} on a plate.');
    await page.waitForFunction(() => !document.querySelector('.errors li'));
    await page.locator('.preview-box .chip.chip-ing', { hasText: '2 slices bread' }).waitFor();
    assert.equal(await page.locator('.preview-box button.chip-timer').textContent(), '3 minutes');
    await save(page);
    await page.getByRole('heading', { name: 'Toast', level: 1 }).waitFor();
    const [post] = writes(stub, 'POST');
    assert.deepEqual(post.body, {
      title: 'Toast', description: 'Crunchy.', tags: ['quick'], categories: [],
      body: 'Toast @bread{2%slices} for ~{3%minutes}.\n\nServe @butter{10%g} on a plate.',
      metadata: { servings: '4-6 people' },
    });
    assert.match(post.headers['idempotency-key'], UUID_RE);
    assert.equal(post.headers['if-match'], undefined, 'a create has no revision');
    assert.ok(post.headers['x-csrf-token']);
  }));

test('typing in the tags field leaves the preview alone until the name becomes a tag', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    await openEditor(page, 'garlic-pasta');
    await page.locator('.preview-recipe > *').first().waitFor();
    const previews = () => stub.log.filter((r) => r.path === '/api/recipes/preview').length;
    const before = previews();
    // the browser's list of names is open while typing: a repaint beside it makes it flicker
    await page.evaluate(() => { document.querySelector('.preview-recipe').firstElementChild.dataset.kept = '1'; });
    await tagInput(page).pressSequentially('zes', { delay: 30 });
    await page.waitForTimeout(700);
    assert.equal(previews(), before, 'no preview was asked for');
    assert.equal(await page.locator('.preview-recipe > [data-kept]').count(), 1, 'the preview was not painted again');
    assert.equal(await page.locator('.editor-bar').textContent().then((t) => /Unsaved changes/.test(t)), false, 'nothing of the recipe changed yet');
    // Enter makes it a tag: now the recipe changed
    await tagInput(page).press('Enter');
    await page.locator('.preview-head .tag', { hasText: 'zes' }).waitFor();
    assert.match(await page.locator('.editor-bar').textContent(), /Unsaved changes/);
  }));

test('new recipe: integer servings and times are sent as numbers', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    await openEditor(page, null);
    await page.fill('input[name=title]', 'Eggs');
    await page.fill('input[name=servings]', '2');
    await page.fill('input[name=prep]', '5');
    await page.fill('input[name=cook]', '7');
    await page.fill('textarea[name=body]', 'Boil @eggs{2}.');
    await save(page);
    await page.getByRole('heading', { name: 'Eggs', level: 1 }).waitFor();
    const [post] = writes(stub, 'POST');
    assert.equal(post.body.servings, 2);
    assert.equal(post.body.prep_minutes, 5);
    assert.equal(post.body.cook_minutes, 7);
    assert.equal(post.body.metadata, undefined);
  }));

test('new recipe: a taken path (409) is reported, nothing navigates', () =>
  withPage({ login: 'alice', allowHttp: [409] }, async ({ page, stub }) => {
    await openEditor(page, null);
    stub.override('POST', '/api/recipes/preview', 200, (e) => ({ ...JSON.parse(JSON.stringify(DUMP.preview_body_lint)), errors: [], ok: true, exists: false, path: 'toast.cook' }), 5);
    // the real 409 already_exists body (write-responses.json), for the path this form plans
    stub.override('POST', '/api/recipes', 409, { error: { ...WR.create_already_exists.body.error, message: 'toast.cook already exists; use a different title or slug, or update that recipe', path: 'toast.cook' } });
    await page.fill('input[name=title]', 'Toast');
    await page.fill('textarea[name=body]', 'Toast @bread{2%slices}.');
    await save(page);
    const banner = page.locator('.banner');
    await banner.waitFor();
    assert.match(await banner.textContent(), /toast\.cook already exists.*Change the title/);
    assert.equal(await banner.getByRole('button').count(), 0, 'already_exists is not a "reload" conflict');
    assert.equal(await page.evaluate(() => location.hash), '#/new/type');
    assert.equal(await page.locator('form button[type=submit]').isDisabled(), false, 'the user can change the title and save');
    assert.ok(await page.locator('input[name=slug]').isVisible(), 'the file name field is shown');
  }));

test('edit without changes sends the file back byte for byte, with its revision and an idempotency key', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    await openEditor(page, 'garlic-pasta');
    assert.equal(await page.inputValue('input[name=title]'), 'Garlic Pasta');
    assert.equal(await page.inputValue('input[name=servings]'), '4-6 people');
    assert.equal(await page.inputValue('input[name=description]'), 'Quick weeknight pasta.');
    assert.ok(await page.locator('input[name=slug]').isDisabled());
    assert.equal(await page.inputValue('textarea[name=body]'), PASTA_SRC.split('---\n\n')[1]);
    await save(page);
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    const [put] = writes(stub, 'PUT');
    assert.equal(put.body.cook, PASTA_SRC);
    assert.equal(put.body.expected_revision, DUMP.detail_pasta.blob_sha);
    assert.equal(put.headers['if-match'], `"${DUMP.detail_pasta.blob_sha}"`);
    assert.match(put.headers['idempotency-key'], UUID_RE);
    assert.deepEqual(Object.keys(put.body).sort(), ['cook', 'expected_revision']);
  }));

test('edit keeps description, unknown keys and servings text (the form must not drop what it does not know)', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    await openEditor(page, 'garlic-pasta');
    await page.fill('input[name=source]', 'Aunt May');
    await page.fill('input[name=prep]', '12');
    await tagInput(page).fill('pasta');
    await tagInput(page).press('Enter');
    await page.fill('textarea[name=body]', (await page.inputValue('textarea[name=body]')).replace('200%g', '250%g'));
    await save(page);
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    const [put] = writes(stub, 'PUT');
    assert.equal(put.body.cook, [
      '---',
      'title: Garlic Pasta',
      'description: Quick weeknight pasta.',
      'servings: 4-6 people',
      'tags: [quick, vegetarian, pasta]',
      'category: Dinner',
      'prep time: 12 minutes',
      'cook time: 15 minutes',
      'source: Aunt May',
      'x-origin: family notebook',
      '---',
      '',
      PASTA_SRC.split('---\n\n')[1].replace('200%g', '250%g'),
    ].join('\n'));
    // only the file text and the revision are sent: no form fields for the server to rebuild from
    assert.equal(put.body.title, undefined);
    assert.equal(put.body.body, undefined);
    // the view shows the saved result
    assert.match(await page.locator('.meta').textContent(), /Source: Aunt May/);
  }));

test('edit of a ">>" metadata recipe rewrites only the changed line', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    await openEditor(page, 'bread');
    await page.fill('input[name=title]', 'Country Bread');
    await page.fill('input[name=description]', 'Overnight loaf');
    await save(page);
    await page.getByRole('heading', { name: 'Country Bread', level: 1 }).waitFor();
    const [put] = writes(stub, 'PUT');
    assert.equal(put.body.cook, BREAD_SRC.replace('>> title: Bread\n', '>> title: Country Bread\n').replace('>> tags: baking\n', '>> tags: baking\n>> description: Overnight loaf\n'));
  }));

test('edit preview sends the file text and maps lint lines past the front matter', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    await openEditor(page, 'garlic-pasta');
    const body = await page.inputValue('textarea[name=body]');
    await page.fill('textarea[name=body]', body + '\nGarnish with @parsley{1%tbsp\n');
    const err = page.locator('.errors li');
    await err.first().waitFor();
    // the new line is line 12 of the body (line 23 of the file)
    assert.match(await err.first().textContent(), /^line 12: unclosed/);
    const pv = stub.requests('POST', '/api/recipes/preview').at(-1);
    assert.equal(pv.body.id, DUMP.detail_pasta.id);
    assert.ok(pv.body.cook.startsWith('---\ntitle: Garlic Pasta\n'));
  }));

test('save conflict (409): the user is told, offered a reload, and nothing is resent', () =>
  withPage({ login: 'alice', stub: { revisions: true }, allowHttp: [409] }, async ({ page, stub }) => {
    await openEditor(page, 'garlic-pasta');
    // someone else saves in the meantime
    const d = stub.resolve('garlic-pasta');
    d.blob_sha = 'c0ffee0000000000000000000000000000000000';
    d.cook_source = d.cook_source.replace('Grandma', 'Grandpa');
    d.source = 'Grandpa';
    await page.fill('input[name=source]', 'Me');
    await save(page);
    const banner = page.locator('.banner');
    await banner.waitFor();
    const text = await banner.textContent();
    assert.match(text, /Not saved: this recipe was changed since you opened it \(it is now at version c0ffee00\)/);
    assert.match(text, /would overwrite/);
    await page.waitForTimeout(300);
    assert.equal(writes(stub, 'PUT').length, 1, 'no automatic retry');
    assert.equal(await page.inputValue('input[name=source]'), 'Me', 'the user keeps their edits until they choose to reload');
    await banner.getByRole('button', { name: 'Reload current version' }).click();
    await page.getByRole('dialog').getByRole('button', { name: 'Discard and reload' }).click();
    await page.waitForFunction(() => document.querySelector('input[name=source]')?.value === 'Grandpa');
    // a save now carries the new revision and succeeds
    await page.fill('input[name=source]', 'Me');
    await save(page);
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    const last = writes(stub, 'PUT').at(-1);
    assert.equal(last.body.expected_revision, 'c0ffee0000000000000000000000000000000000');
    assert.match(last.body.cook, /source: Me/);
  }));

test('a save without an answer (502 from a proxy) is resolved via /api/operations: not saved, retried with the same key; a changed form gets a new key', () =>
  withPage({ login: 'alice', allowHttp: [502] }, async ({ page, stub }) => {
    await openEditor(page, 'garlic-pasta');
    await page.fill('input[name=source]', 'Aunt May');
    stub.override('PUT', /^\/api\/recipes\/[^/]+$/, 502, { error: { code: 'bad_gateway', message: 'upstream timed out' } }, 2);
    await save(page);
    const banner = page.locator('.banner', { hasText: 'Not saved.' });
    await banner.waitFor();
    assert.match(await banner.textContent(), /Not saved\. Retrying is safe/);
    const key0 = writes(stub, 'PUT')[0].headers['idempotency-key'];
    assert.ok(stub.requests('GET', '/api/operations/' + key0).length >= 1, 'the outcome was looked up by the idempotency key');
    await banner.getByRole('button', { name: 'Retry save' }).click();
    await waitForRequests(stub, 'PUT', /^\/api\/recipes\//, 2);
    await page.locator('.banner', { hasText: 'Not saved.' }).waitFor();
    await page.fill('input[name=source]', 'Aunt June');
    await page.locator('.banner').getByRole('button', { name: 'Retry save' }).click();
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    const keys = writes(stub, 'PUT').map((r) => r.headers['idempotency-key']);
    assert.equal(keys.length, 3);
    assert.equal(keys[0], keys[1], 'a retry of the same save reuses the key');
    assert.notEqual(keys[2], keys[1], 'a different request gets a new key');
  }));

test('outcome_unknown (502): polls the operation; "saved" shows the recipe and never saves again', () =>
  withPage({ login: 'alice', allowHttp: [502, 404] }, async ({ page, stub }) => {
    await openEditor(page, null);
    await page.fill('input[name=title]', 'Toast');
    await page.fill('textarea[name=body]', 'Toast @bread{2%slices}.');
    let polls = 0;
    stub.override('POST', '/api/recipes', 502, (e) => {
      // the push landed but its confirmation was lost: the recipe exists, the index has it
      const key = e.headers['idempotency-key'];
      const created = stub.create({ title: 'Toast', body: 'Toast @bread{2%slices}.' }, key).body;
      stub.operations.set(key, () => (++polls < 2 ? { ...WR.operation_unknown.body, operation_id: key }
        : { ...WR.operation_saved_indexed.body, operation_id: key, id: created.id, path: created.path, revision: created.revision }));
      return { error: { ...WR.update_outcome_unknown.body.error, operation_id: key, message: 'the save may or may not have reached the recipe repository' } };
    });
    await save(page);
    await page.getByRole('heading', { name: 'Toast', level: 1 }).waitFor({ timeout: 8000 });
    assert.equal(writes(stub, 'POST').length, 1, 'no second create');
    assert.ok(polls >= 2);
  }));

test('outcome_unknown (502) while the repository stays unreachable: says so and retries with the same key', () =>
  withPage({ login: 'alice', allowHttp: [502], clock: true }, async ({ page, stub }) => {
    await openEditor(page, 'bread');
    await page.fill('input[name=source]', 'Bakery');
    stub.override('PUT', /^\/api\/recipes\/[^/]+$/, 502, (e) => ({ error: { ...WR.update_outcome_unknown.body.error, operation_id: e.headers['idempotency-key'] } }));
    const unknown = (k) => ({ ...WR.operation_unknown.body, operation_id: k });
    const origOp = stub.operation.bind(stub);
    stub.operation = (id) => (stub.idem.has(id) ? origOp(id) : { status: 200, body: unknown(id) });
    await save(page);
    const banner = page.locator('.banner', { hasText: 'Not known yet' });
    await waitForRequests(stub, 'GET', /^\/api\/operations\//, 1);
    for (let i = 0; i < 20 && !(await banner.count()); i++) {
      await page.clock.runFor(2000);
      await page.waitForTimeout(20);
    }
    await banner.waitFor();
    assert.ok(stub.requests('GET', '/api/operations/').length >= 3, 'polled while unknown');
    assert.match(await banner.textContent(), /cannot be reached.*will not save it twice/);
    await banner.getByRole('button', { name: 'Check again / retry' }).click();
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    const keys = writes(stub, 'PUT').map((r) => r.headers['idempotency-key']);
    assert.equal(keys.length, 2);
    assert.equal(keys[0], keys[1]);
  }));

test('not_saved (502) and remote_busy (409) offer a retry with the same key', () =>
  withPage({ login: 'alice', allowHttp: [502, 409] }, async ({ page, stub }) => {
    await openEditor(page, 'bread');
    await page.fill('input[name=source]', 'Bakery');
    stub.override('PUT', /^\/api\/recipes\/[^/]+$/, 502, (e) => ({ error: { ...WR.update_not_saved.body.error, message: 'not saved: the remote refused the push: [remote rejected] (pre-receive hook declined)', operation_id: e.headers['idempotency-key'] } }));
    await save(page);
    let banner = page.locator('.banner', { hasText: 'Not saved:' });
    await banner.waitFor();
    assert.match(await banner.textContent(), /remote refused the push.*Retrying is safe/);
    stub.override('PUT', /^\/api\/recipes\/[^/]+$/, 409, (e) => ({ error: { ...WR.update_remote_busy.body.error, operation_id: e.headers['idempotency-key'] } }));
    await banner.getByRole('button', { name: 'Retry save' }).click();
    banner = page.locator('.banner', { hasText: 'kept changing' });
    await banner.waitFor();
    assert.equal(await banner.getByRole('button', { name: 'Reload current version' }).count(), 0, 'remote_busy is not a revision conflict');
    await banner.getByRole('button', { name: 'Retry save' }).click();
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    const keys = writes(stub, 'PUT').map((r) => r.headers['idempotency-key']);
    assert.equal(keys.length, 3);
    assert.equal(new Set(keys).size, 1, 'one key for the whole save');
    assert.equal(writes(stub, 'PUT')[2].body.expected_revision, DUMP.detail_bread.blob_sha);
  }));

test('a save the index cannot read: saved, with the diagnostic, and no second save offered', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    await openEditor(page, null);
    await page.fill('input[name=title]', 'Odd');
    await page.fill('textarea[name=body]', 'Cook @odd{1}.');
    const orig = stub.create.bind(stub);
    stub.create = (...a) => {
      const r = orig(...a);
      r.body = { ...r.body, recipe: null, indexable: false, diagnostic: { ...DUMP.detail_stale.diagnostic, path: 'odd.cook', class: 'database', message: 'the index rejected this file: value too long' } };
      return r;
    };
    await save(page);
    const banner = page.locator('.banner', { hasText: 'Saved, but the recipe cannot be shown' });
    await banner.waitFor();
    assert.match(await banner.textContent(), /value too long.*odd\.cook.*do not save it again/);
    assert.equal(await page.locator('form button[type=submit]').isDisabled(), true);
    assert.equal(writes(stub, 'POST').length, 1);
  }));

test('saved with indexing pending (create): says so, never offers to save again, polls until it appears', () =>
  withPage({ login: 'alice', stub: { indexPending: true, pendingPolls: 2 }, allowHttp: [404] }, async ({ page, stub }) => {
    await openEditor(page, null);
    await page.fill('input[name=title]', 'Toast');
    await page.fill('textarea[name=body]', 'Toast @bread{2%slices}.');
    await save(page);
    const banner = page.locator('.banner.banner-ok');
    await banner.waitFor();
    assert.match(await banner.textContent(), /Saved\..*being indexed.*do not need to save it again/);
    assert.equal(await page.locator('form button[type=submit]').isDisabled(), true);
    assert.equal(await page.locator('textarea[name=body]').isDisabled(), true);
    await page.getByRole('heading', { name: 'Toast', level: 1 }).waitFor({ timeout: 8000 });
    assert.equal(writes(stub, 'POST').length, 1);
    const id = writes(stub, 'POST')[0] && stub.resolve('toast').id;
    assert.ok(stub.requests('GET', '/api/recipes/' + id).length >= 3, 'polled until the recipe was readable');
  }));

test('saved with indexing pending (update): waits for the new revision', () =>
  withPage({ login: 'alice', stub: { indexPending: true, pendingPolls: 2 } }, async ({ page, stub }) => {
    await openEditor(page, 'bread');
    await page.fill('input[name=source]', 'Bakery');
    await save(page);
    await page.locator('.banner.banner-ok').waitFor();
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor({ timeout: 8000 });
    assert.match(await page.locator('.meta').textContent(), /Source: Bakery/);
    assert.equal(writes(stub, 'PUT').length, 1);
  }));

test('editing a stale recipe: banner, current file text, current revision', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    await openEditor(page, 'old-soup');
    assert.match(await page.locator('.banner').first().textContent(), /NUL byte/);
    assert.match(await page.inputValue('textarea[name=body]'), /Simmer @leeks\{3\}/);
    await page.fill('textarea[name=body]', 'Simmer @leeks{3} for ~{25%minutes}.\n');
    await save(page);
    await page.getByRole('heading', { name: 'Old Soup' }).first().waitFor();
    const [put] = writes(stub, 'PUT');
    assert.equal(put.body.expected_revision, DUMP.detail_stale.diagnostic.blob_sha);
    assert.equal(put.body.cook, '>> title: Old Soup v2\n\nSimmer @leeks{3} for ~{25%minutes}.\n');
  }));

// ---- more editor behaviour ------------------------------------------------------------------------

test('insert toolbar: each item writes correct Cooklang at the cursor, keeps focus, and Ctrl+Z undoes it', () =>
  withPage({ login: 'alice' }, async ({ page }) => {
    await openEditor(page, null);
    await page.fill('input[name=title]', 'Garlic oil');
    const ta = page.locator('textarea[name=body]');
    await ta.fill('Heat in a pan.');
    await ta.evaluate((t) => t.setSelectionRange(4, 4)); // after "Heat"
    const toolbar = page.getByRole('toolbar', { name: 'Insert into the steps' });
    await toolbar.getByRole('button', { name: 'Ingredient' }).click();
    const pop = page.getByRole('dialog', { name: 'Insert an ingredient' });
    await pop.getByLabel('Name').fill('olive oil');
    await pop.getByLabel(/^Amount/).fill('2');
    await pop.getByLabel(/^Unit/).fill('tbsp');
    assert.match(await pop.textContent(), /Writes @olive oil\{2%tbsp\}/);
    await pop.getByLabel(/^Unit/).press('Enter');
    assert.equal(await ta.inputValue(), 'Heat @olive oil{2%tbsp} in a pan.');
    assert.equal(await page.evaluate(() => document.activeElement.name), 'body', 'focus is back in the text');
    assert.equal(await ta.evaluate((t) => t.selectionStart), 'Heat @olive oil{2%tbsp}'.length);
    await page.keyboard.press('Control+z');
    assert.equal(await ta.inputValue(), 'Heat in a pan.', 'undo removes the insertion');
    await page.keyboard.press('Control+Shift+z');
    assert.equal(await ta.inputValue(), 'Heat @olive oil{2%tbsp} in a pan.');

    // cookware replaces the selected word, keeps the braces for a name with spaces
    await ta.evaluate((t) => { const i = t.value.indexOf('pan'); t.setSelectionRange(i, i + 3); });
    await toolbar.getByRole('button', { name: 'Cookware' }).click();
    const cw = page.getByRole('dialog', { name: 'Insert cookware' });
    assert.equal(await cw.getByLabel('Name').inputValue(), 'pan', 'the selection is the suggested name');
    await cw.getByLabel('Name').fill('large pan');
    await cw.getByRole('button', { name: 'Insert' }).click();
    assert.equal(await ta.inputValue(), 'Heat @olive oil{2%tbsp} in a #large pan{}.');

    // timer at the end
    await ta.evaluate((t) => t.setSelectionRange(t.value.length - 1, t.value.length - 1));
    await toolbar.getByRole('button', { name: 'Timer' }).click();
    const tm = page.getByRole('dialog', { name: 'Insert a timer' });
    await tm.getByLabel(/^Duration/).fill('9');
    await tm.getByLabel(/^Duration/).press('Enter');
    assert.equal(await ta.inputValue(), 'Heat @olive oil{2%tbsp} in a #large pan{} ~{9%minutes}.');

    // a section and a note go on their own lines
    await ta.evaluate((t) => t.setSelectionRange(0, 0));
    await toolbar.getByRole('button', { name: 'Section' }).click();
    await page.getByRole('dialog', { name: 'Insert a section heading' }).getByLabel('Section name').fill('Sauce');
    await page.keyboard.press('Enter');
    await ta.evaluate((t) => t.setSelectionRange(t.value.length, t.value.length));
    await toolbar.getByRole('button', { name: 'Note' }).click();
    await page.getByRole('dialog', { name: 'Insert a note' }).getByLabel(/^Note/).fill('Do not burn the garlic.');
    await page.keyboard.press('Enter');
    assert.equal(await ta.inputValue(), '== Sauce ==\n\nHeat @olive oil{2%tbsp} in a #large pan{} ~{9%minutes}.\n\n> Do not burn the garlic.\n');
    // the preview picks it up
    await page.locator('.preview-box .method-section-title', { hasText: 'Sauce' }).waitFor();
    await page.locator('.preview-box .note', { hasText: 'Do not burn the garlic.' }).waitFor();
  }));

test('live preview: out-of-order answers are ignored (the latest text wins)', () =>
  withPage({ login: 'alice' }, async ({ page }) => {
    await openEditor(page, null);
    let n = 0;
    await page.route('**/api/recipes/preview', async (route) => {
      n += 1;
      if (n === 1) await new Promise((r) => setTimeout(r, 900)); // the first answer comes last
      await route.continue();
    });
    await page.fill('input[name=title]', 'Breakfast');
    await page.waitForTimeout(400);
    n = 0;
    await page.fill('textarea[name=body]', 'Toast @bread{2%slices}.');
    await page.waitForTimeout(400);
    await page.fill('textarea[name=body]', 'Fry @eggs{2}.');
    await page.locator('.preview-box .chip.chip-ing', { hasText: '2 eggs' }).waitFor();
    await page.waitForTimeout(900);
    assert.equal(n, 2);
    assert.equal(await page.locator('.preview-box .chip.chip-ing', { hasText: 'bread' }).count(), 0, 'the stale answer did not replace the newer preview');
  }));

test('a lint message links to its line in the text', () =>
  withPage({ login: 'alice' }, async ({ page }) => {
    await openEditor(page, null);
    await page.fill('input[name=title]', 'Toast');
    await page.fill('textarea[name=body]', 'Toast @bread{2%slices}.\n\nServe @butter{10%g on a plate.');
    await page.locator('.errors li').first().waitFor();
    await page.locator('.errors li').first().getByRole('button', { name: 'line 3' }).click();
    const sel = await page.locator('textarea[name=body]').evaluate((t) => t.value.slice(t.selectionStart, t.selectionEnd));
    assert.equal(sel, 'Serve @butter{10%g on a plate.');
  }));

test('Cancel on a new recipe asks to discard; after "Discard" the next visit starts empty', () =>
  withPage({ login: 'alice' }, async ({ page }) => {
    await openEditor(page, null);
    await page.fill('input[name=title]', 'Half a soup');
    await page.getByRole('link', { name: 'Cancel' }).click();
    let dlg = page.getByRole('dialog', { name: 'Discard this recipe?' });
    await dlg.waitFor();
    await dlg.getByRole('button', { name: 'Keep editing' }).click();
    assert.equal(await page.inputValue('input[name=title]'), 'Half a soup');
    await page.getByRole('link', { name: 'Cancel' }).click();
    dlg = page.getByRole('dialog', { name: 'Discard this recipe?' });
    await dlg.getByRole('button', { name: 'Discard' }).click();
    await page.getByRole('heading', { level: 1, name: 'Add a recipe' }).waitFor();
    await openEditor(page, null);
    assert.equal(await page.inputValue('input[name=title]'), '', 'the discarded text is not kept for the next visit');
  }));

test('unsaved changes: Cancel asks first; "Keep editing" stays, "Leave" goes; an unchanged edit leaves without asking; the tab close is guarded', () =>
  withPage({ login: 'alice' }, async ({ page }) => {
    await openEditor(page, 'bread');
    // unchanged: no question
    await page.getByRole('link', { name: 'Cancel' }).click();
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    assert.equal(await page.getByRole('dialog').count(), 0);
    await openEditor(page, 'bread');
    assert.equal(await page.evaluate(async () => (await import('/assets/js/views/editor.js')).leave({ unload: true })), true);
    await page.fill('input[name=source]', 'Bakery');
    assert.match(await page.locator('.editor-bar-status').textContent(), /Unsaved changes/);
    // closing the tab or reloading: the router's beforeunload asks leave({ unload: true })
    assert.equal(await page.evaluate(async () => (await import('/assets/js/views/editor.js')).leave({ unload: true })), false);
    assert.equal(await page.evaluate(() => { const e = new Event('beforeunload', { cancelable: true }); window.dispatchEvent(e); return e.defaultPrevented; }), true);
    await page.getByRole('link', { name: 'Cancel' }).click();
    const dlg = page.getByRole('dialog', { name: 'Leave without saving?' });
    await dlg.waitFor();
    await dlg.getByRole('button', { name: 'Keep editing' }).click();
    await page.waitForFunction(() => location.hash === '#/r/bread/edit');
    assert.equal(await page.getByRole('heading', { name: 'Edit recipe' }).count(), 1);
    assert.equal(await page.inputValue('input[name=source]'), 'Bakery');
    await page.getByRole('link', { name: 'Cancel' }).click();
    await page.getByRole('dialog', { name: 'Leave without saving?' }).getByRole('button', { name: 'Leave' }).click();
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
  }));

test('after a successful save the guard does not ask, the recipe opens with a toast', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    await openEditor(page, 'bread');
    await page.fill('input[name=source]', 'Bakery');
    await page.keyboard.press('Control+s');
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    assert.equal(await page.getByRole('dialog').count(), 0);
    await page.locator('.toast', { hasText: 'Changes saved.' }).waitFor();
    assert.equal(writes(stub, 'PUT').length, 1);
  }));

test('a replayed save answer counts as saved and opens the recipe', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    await openEditor(page, null);
    await page.fill('input[name=title]', 'Toast');
    await page.fill('textarea[name=body]', 'Toast @bread{2%slices}.');
    stub.override('POST', '/api/recipes', 201, { ...WR.create_replayed.body, id: DUMP.detail_bread.id, path: 'bread.cook', recipe: null });
    await save(page);
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    assert.equal(writes(stub, 'POST').length, 1);
  }));

test('428 and 422 (key reused) are shown; after a reused key the next save gets a new key', () =>
  withPage({ login: 'alice', allowHttp: [428, 422] }, async ({ page, stub }) => {
    await openEditor(page, 'bread');
    await page.fill('input[name=source]', 'Bakery');
    stub.override('PUT', /^\/api\/recipes\/[^/]+$/, 428, WR.update_revision_required.body);
    await save(page);
    await page.locator('.banner', { hasText: 'needs the recipe\'s current revision' }).waitFor();
    stub.override('PUT', /^\/api\/recipes\/[^/]+$/, 422, WR.create_key_reused.body);
    await save(page);
    await page.locator('.banner', { hasText: 'was already used for a different request' }).waitFor();
    assert.equal(await page.locator('form button[type=submit]').isDisabled(), false);
    await save(page);
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    const keys = writes(stub, 'PUT').map((r) => r.headers['idempotency-key']);
    assert.equal(keys.length, 3);
    assert.equal(keys[0], keys[1], '428: the same request keeps its key');
    assert.notEqual(keys[2], keys[1], 'after key_reused a new key is used');
  }));

test('session expired on save: "Log in" keeps the form, and after logging in it is back with its original revision', () =>
  withPage({ login: 'alice', allowHttp: [401] }, async ({ page, stub }) => {
    await openEditor(page, 'garlic-pasta');
    await page.fill('input[name=source]', 'Aunt May');
    stub.override('PUT', /^\/api\/recipes\/[^/]+$/, 401, { error: { code: 'unauthorized', message: 'missing or invalid credentials' } });
    await save(page);
    const banner = page.locator('.banner', { hasText: 'session has expired' });
    await banner.waitFor();
    await banner.getByRole('link', { name: 'Log in' }).click();
    await page.getByRole('heading', { name: 'Log in' }).waitFor();
    assert.equal(await page.getByRole('dialog').count(), 0, 'no "leave without saving" question: the form is kept');
    await page.getByLabel('User name').fill('alice');
    await page.getByLabel('Password').fill('pw');
    await page.getByRole('button', { name: 'Log in' }).click();
    await page.getByRole('heading', { name: 'Edit recipe' }).waitFor();
    assert.equal(await page.inputValue('input[name=source]'), 'Aunt May');
    await page.locator('.banner', { hasText: 'Your changes were kept.' }).waitFor();
    await save(page);
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    const put = writes(stub, 'PUT').at(-1);
    assert.equal(put.body.expected_revision, DUMP.detail_pasta.blob_sha);
    assert.match(put.body.cook, /source: Aunt May\nx-origin: family notebook/);
  }));

