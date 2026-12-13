'use strict';
// Settings, Recently deleted (views/settings/deleted.js): for administrators only; the list
// (newest first, recipes deleted together grouped, "Show more", the empty state), Preview in a
// sheet, and Restore: asks first, sends an idempotency key, asks for a new name when the old one
// is taken (409 path_taken), offers to leave lost pictures out (422 missing_pictures), says what
// came back and takes the recipe out of the list. A delete on the recipe page shows up here.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { audit } = require('./lib/a11y.cjs');
after(closeBrowser);

const ACCOUNTS = [{ name: 'admin', password: 'adminpass', role: 'admin' }, { name: 'Uma', password: 'umapass12', role: 'user' }];
const LOST = 'images/cd/' + 'cd'.repeat(32) + '.png';
const C1 = '1'.repeat(40), C2 = '2'.repeat(40), C3 = '3'.repeat(40);
const DELETED = [
  { commit: C1, path: 'soup.cook', source: '---\ntitle: Leek soup\ndescription: Warming.\n---\n\nSimmer @leeks{3} in @stock{1%l}.\n', deleted_by: 'alice', deleted_at: '2026-12-01T10:00:00Z' },
  { commit: C2, path: 'cake.cook', source: '---\ntitle: Cake\n---\n\nBake @flour{200%g}.\n', deleted_by: null, op_type: null, subject: 'clean up', deleted_at: '2026-11-20T09:00:00Z' },
  { commit: C2, path: 'pie.cook', source: '---\ntitle: Pie\n---\n\nBake @apples{4}.\n', deleted_by: null, op_type: null, subject: 'clean up', deleted_at: '2026-11-20T09:00:00Z' },
  { commit: C3, path: 'toast.cook', source: `---\ntitle: Toast\n---\n\nToast it. [- image: ${LOST} -]\n`, deleted_by: 'bob', deleted_at: '2026-11-01T08:00:00Z', lost: [LOST] },
];
const asAdmin = (stub = {}, more = {}) => ({ login: 'admin', hash: '#/settings/deleted', ...more, stub: { accounts: ACCOUNTS, deleted: DELETED, ...stub } });

const region = (page) => page.getByRole('region', { name: 'Recently deleted recipes', exact: true });
const rowOf = (page, path) => region(page).locator(`.deleted-row[data-path="${path}"]`);
const toastText = (page) => page.locator('#toasts .toast .toast-msg').last().textContent();
async function ready(page) { await region(page).locator('.deleted-row, .empty-state').first().waitFor(); }

test('Recently deleted lists the deleted recipes, newest first, grouped when deleted together', () =>
  withPage(asAdmin(), async ({ page }) => {
    await ready(page);
    const r = region(page);
    assert.deepEqual(await r.locator('.deleted-title').allTextContents(), ['Leek soup', 'Cake', 'Pie', 'Toast']);
    // who and when on a single row; the group says it once
    assert.match(await rowOf(page, 'soup.cook').locator('.deleted-meta').textContent(), /alice/);
    assert.match(await rowOf(page, 'toast.cook').locator('.deleted-meta').textContent(), /bob/);
    const group = r.getByRole('region', { name: '2 recipes deleted together' });
    assert.equal(await group.locator('.deleted-row').count(), 2);
    assert.match(await group.locator('.deleted-group-meta').textContent(), /Outside Simmer/);
    assert.equal(await rowOf(page, 'cake.cook').locator('.deleted-meta').count(), 0);
    assert.match(await rowOf(page, 'toast.cook').locator('.deleted-pics').textContent(), /1 picture/);
    // every row names its recipe in its buttons
    await r.getByRole('button', { name: 'Preview Leek soup' }).waitFor();
    await r.getByRole('button', { name: 'Restore Pie' }).waitFor();
    assert.deepEqual(await audit(page), []);
  }));

test('Recently deleted: Show more asks for the next page with the cursor of the last entry', () =>
  withPage(asAdmin({ deleted: Array.from({ length: 55 }, (_, i) => ({ commit: (i + 10).toString(16).padStart(40, 'a'), path: `r${i}.cook`, source: `---\ntitle: Recipe ${i}\n---\n\nStir.\n` })) }), async ({ page, stub }) => {
    await ready(page);
    const r = region(page);
    assert.equal(await r.locator('.deleted-row').count(), 50);
    await r.getByRole('button', { name: 'Show more' }).click();
    await r.locator('.deleted-row').nth(54).waitFor();
    assert.equal(await r.getByRole('button', { name: 'Show more' }).count(), 0);
    const reqs = stub.requests('GET', '/api/admin/deleted');
    assert.equal(reqs[1].query.before, `${(59).toString(16).padStart(40, 'a')}:r49.cook`);
    // the focus goes to the first new row
    assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Preview Recipe 50');
  }));

test('Recently deleted: an empty list says so', () =>
  withPage(asAdmin({ deleted: [] }), async ({ page }) => {
    await ready(page);
    await region(page).getByRole('heading', { name: 'Nothing deleted' }).waitFor();
    assert.equal(await region(page).getByRole('button', { name: 'Show more' }).count(), 0);
  }));

test('Recently deleted: Preview shows the recipe as it was, and can restore it', () =>
  withPage(asAdmin(), async ({ page, stub }) => {
    await ready(page);
    await region(page).getByRole('button', { name: 'Preview Leek soup' }).click();
    const sheet = page.getByRole('dialog', { name: 'Leek soup' });
    await sheet.getByRole('heading', { name: 'Leek soup', level: 3 }).waitFor();
    assert.match(await sheet.textContent(), /Warming\./);
    assert.match(await sheet.textContent(), /leeks/);
    assert.match(await sheet.textContent(), /Deleted .* · alice\./);
    const q = stub.requests('GET', '/api/admin/deleted/preview')[0].query;
    assert.deepEqual([q.commit, q.path], [C1, 'soup.cook']);
    await sheet.getByRole('button', { name: 'Restore this recipe' }).click();
    await page.getByRole('dialog', { name: 'Restore this recipe?' }).getByRole('button', { name: 'Restore' }).click();
    await page.getByRole('dialog', { name: 'Leek soup' }).waitFor({ state: 'detached' });
    assert.match(await toastText(page), /Restored “Leek soup”\./);
    assert.equal(await rowOf(page, 'soup.cook').count(), 0, 'no longer in the list');
  }));

test('Recently deleted: a lost picture is said in the preview', () =>
  // the lost picture's address answers 404, as on the real server
  withPage(asAdmin({}, { allowHttp: [404] }), async ({ page }) => {
    await ready(page);
    await region(page).getByRole('button', { name: 'Preview Toast' }).click();
    const sheet = page.getByRole('dialog', { name: 'Toast' });
    await sheet.locator('.banner', { hasText: '1 picture of this recipe is no longer in the collection' }).waitFor();
  }));

test('Recently deleted: Restore asks first, sends the commit and path with an idempotency key, and says where the recipe is', () =>
  withPage(asAdmin(), async ({ page, stub }) => {
    await ready(page);
    await region(page).getByRole('button', { name: 'Restore Cake' }).click();
    const ask = page.getByRole('dialog', { name: 'Restore this recipe?' });
    assert.match(await ask.textContent(), /“Cake” is saved again as a new change\. Nothing in the history is lost\./);
    // Cancel sends nothing
    await ask.getByRole('button', { name: 'Cancel' }).click();
    assert.equal(stub.requests('POST', '/api/admin/deleted/restore').length, 0);
    await region(page).getByRole('button', { name: 'Restore Cake' }).click();
    await page.getByRole('dialog', { name: 'Restore this recipe?' }).getByRole('button', { name: 'Restore' }).click();
    const [req] = await waitForRequests(stub, 'POST', '/api/admin/deleted/restore');
    assert.deepEqual(req.body, { commit: C2, path: 'cake.cook' });
    assert.match(req.headers['idempotency-key'], /^[0-9a-f-]{36}$/);
    assert.ok(req.headers['x-csrf-token'], 'a write carries the CSRF token');
    await page.locator('#toasts .toast', { hasText: 'Restored “Cake”.' }).waitFor();
    assert.equal(await rowOf(page, 'cake.cook').count(), 0);
    // the group has one recipe left: it is shown as a single row
    assert.equal(await region(page).getByRole('region', { name: /deleted together/ }).count(), 0);
    assert.ok(stub.resolve('cake.cook'), 'the recipe is back');
    // Open goes to the recipe
    await page.locator('#toasts .toast').last().getByRole('button', { name: 'Open' }).click();
    await page.getByRole('heading', { name: 'Cake', level: 1 }).waitFor();
  }));

test('Recently deleted: a taken file name asks for a new one', () =>
  withPage(asAdmin({ deleted: [{ commit: C1, path: 'bread.cook', source: '---\ntitle: Old bread\n---\n\nKnead.\n' }] }, { allowHttp: [409] }), async ({ page, stub }) => {
    await ready(page);
    await region(page).getByRole('button', { name: 'Restore Old bread' }).click();
    await page.getByRole('dialog', { name: 'Restore this recipe?' }).getByRole('button', { name: 'Restore' }).click();
    const ask = page.getByRole('dialog', { name: 'The name is taken' });
    const name = ask.getByRole('textbox', { name: 'New file name' });
    assert.equal(await name.inputValue(), 'bread-restored');
    await name.fill('');
    await ask.getByRole('button', { name: 'Restore' }).click();
    await ask.locator('.field-error', { hasText: 'Enter a file name.' }).waitFor();
    await name.fill('old-bread');
    await ask.getByRole('button', { name: 'Restore' }).click();
    await page.locator('#toasts .toast', { hasText: 'Restored “Old bread” as old-bread.cook.' }).waitFor();
    const reqs = stub.requests('POST', '/api/admin/deleted/restore');
    assert.equal(reqs.length, 2);
    assert.deepEqual(reqs[1].body, { commit: C1, path: 'bread.cook', new_path: 'old-bread.cook' });
    assert.notEqual(reqs[0].headers['idempotency-key'], reqs[1].headers['idempotency-key'], 'another request, another key');
    assert.ok(stub.resolve('old-bread.cook'));
  }));

test('Recently deleted: lost pictures are left out only when the administrator agrees', () =>
  withPage(asAdmin({}, { allowHttp: [422] }), async ({ page, stub }) => {
    await ready(page);
    const restoreToast = async () => {
      await region(page).getByRole('button', { name: 'Restore Toast' }).click();
      await page.getByRole('dialog', { name: 'Restore this recipe?' }).getByRole('button', { name: 'Restore' }).click();
      return page.getByRole('dialog', { name: 'Some pictures are lost' });
    };
    let lost = await restoreToast();
    assert.match(await lost.textContent(), /1 picture of this recipe is no longer anywhere/);
    await lost.getByRole('button', { name: 'Cancel' }).click();
    assert.equal(stub.requests('POST', '/api/admin/deleted/restore').length, 1);
    assert.equal(await rowOf(page, 'toast.cook').count(), 1, 'still listed');
    lost = await restoreToast();
    await lost.getByRole('button', { name: 'Restore without them' }).click();
    await page.locator('#toasts .toast', { hasText: '1 lost picture left out.' }).waitFor();
    const reqs = stub.requests('POST', '/api/admin/deleted/restore');
    assert.deepEqual(reqs[2].body, { commit: C3, path: 'toast.cook', drop_missing_pictures: true });
  }));

test('Recently deleted: a recipe deleted on its page shows up in the list', () =>
  withPage(asAdmin({ deleted: [] }, { hash: '#/r/bread' }), async ({ page }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    await page.getByRole('button', { name: 'More actions' }).click();
    await page.getByRole('menu', { name: 'More actions' }).getByRole('menuitem', { name: 'Delete' }).click();
    await page.getByRole('dialog').getByRole('button', { name: /^Delete/ }).click();
    await page.waitForFunction(() => !location.hash.startsWith('#/r/'));
    await page.evaluate(() => { location.hash = '#/settings/deleted'; });
    await ready(page);
    assert.deepEqual(await region(page).locator('.deleted-title').allTextContents(), ['Bread']);
    assert.match(await rowOf(page, 'bread.cook').locator('.deleted-meta').textContent(), /admin/);
  }));

test('Recently deleted is not offered to someone who is not an administrator', () =>
  withPage({ login: 'Uma', hash: '#/r/bread', stub: { accounts: ACCOUNTS, deleted: DELETED } }, async ({ page, context }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    const r = await context.request.get('/api/admin/deleted');
    assert.equal(r.status(), 403);
    await page.evaluate(() => { location.hash = '#/settings/deleted'; });
    await page.waitForTimeout(200);
    assert.equal(await page.getByRole('region', { name: 'Recently deleted recipes' }).count(), 0);
  }));

test('Recently deleted at phone width', () =>
  withPage(asAdmin({}, { viewport: { width: 360, height: 740 } }), async ({ page }) => {
    await ready(page);
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    assert.ok(overflow <= 0, `no sideways scrolling (${overflow}px)`);
    const btn = region(page).getByRole('button', { name: 'Restore Leek soup' });
    const h = await btn.evaluate((b) => b.getBoundingClientRect().height);
    assert.ok(h >= 44, `the buttons are big enough to tap (${h}px)`);
  }));
