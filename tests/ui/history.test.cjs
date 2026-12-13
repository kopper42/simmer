'use strict';
// Recipe history (views/recipe-history.js): More > History lists the versions, one version is shown
// with the recipe renderer, "Show changes" shows the diff, and "Restore this version" (can.modify
// only) asks first, mentions pictures, sends the restore with the revision and an idempotency key,
// handles missing pictures and a changed recipe, and shows the recipe again. Also at phone width.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
after(closeBrowser);

const BREAD = '0e2a9b71-8c6d-5cd5-9b75-116c4a2a1fe8';
const GONE = 'images/ab/' + 'ab'.repeat(32) + '.jpg';
const LOST = 'images/cd/' + 'cd'.repeat(32) + '.png';

/** Three versions of Bread: the first by hand, the second by alice, the current one. */
function seed(stub, { gone = [], lost = [] } = {}) {
  const now = stub.recipes.get(BREAD).cook_source;
  const old = now.replace(/>> title: Bread\n/, '>> title: Old Bread\n').replace(/@flour\{[^}]*\}/, '@flour{300%g}');
  const middle = old.replace('>> title: Old Bread\n', `>> title: Middle Bread\n${gone.length || lost.length ? `>> image: ${[...gone, ...lost][0]}\n` : ''}`);
  stub.setHistory(BREAD, [
    { source: old, subject: 'seed', created_by: null, op_type: null, time: '2026-10-01T09:00:00Z' },
    { source: middle, subject: 'Update recipe: Middle Bread', created_by: 'alice', time: '2026-10-15T18:30:00Z', gone, lost },
    { source: now, subject: 'Update recipe: Bread', created_by: 'bob', time: '2026-11-20T08:00:00Z' },
  ]);
  // the commits, newest first (copied: a restore adds to the stub's list)
  return stub.histories.get(BREAD).map((v) => ({ ...v }));
}

async function openHistory(page) {
  await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
  await page.getByRole('button', { name: 'More actions' }).click();
  await page.getByRole('menu', { name: 'More actions' }).getByRole('menuitem', { name: 'History' }).click();
  const sheet = page.getByRole('dialog', { name: 'History' });
  await sheet.locator('.history-row').first().waitFor();
  return sheet;
}

test('History lists the versions, shows one with its changes; no Restore when logged out', () =>
  withPage({ hash: '#/r/bread' }, async ({ page, stub }) => {
    const versions = seed(stub);
    const sheet = await openHistory(page);
    const rows = sheet.locator('.history-row');
    assert.equal(await rows.count(), 3);
    assert.match(await rows.nth(0).textContent(), /Current/);
    assert.match(await rows.nth(0).textContent(), /bob/);
    assert.match(await rows.nth(0).textContent(), /Update recipe: Bread/);
    assert.match(await rows.nth(1).textContent(), /alice.*Update recipe: Middle Bread/);
    assert.match(await rows.nth(2).textContent(), /Edited outside Simmer.*seed/);
    assert.equal(await rows.nth(2).locator('.history-current').count(), 0);
    const list = await waitForRequests(stub, 'GET', `/api/recipes/${BREAD}/history`);
    assert.equal(list[0].query.limit, '30');

    await rows.nth(2).click();
    await sheet.getByRole('heading', { name: 'Old Bread', level: 4 }).waitFor();
    await waitForRequests(stub, 'GET', `/api/recipes/${BREAD}/history/${versions[2].commit}`);
    assert.match(await sheet.locator('ul.ingredients').textContent(), /300 g flour/);
    assert.equal(await sheet.getByRole('button', { name: 'Restore this version' }).count(), 0, 'reading only: no Restore');
    // the changes, on request
    const toggle = sheet.getByRole('button', { name: 'Show changes' });
    assert.equal(await toggle.getAttribute('aria-expanded'), 'false');
    await toggle.click();
    const diff = sheet.locator('pre.history-diff');
    await diff.waitFor();
    assert.equal(await sheet.getByRole('button', { name: 'Hide changes' }).getAttribute('aria-expanded'), 'true');
    assert.match(await diff.locator('.diff-add').first().textContent(), /^\+/);
    await waitForRequests(stub, 'GET', `/api/recipes/${BREAD}/history/${versions[2].commit}`, 2);
    assert.ok(stub.log.some((r) => r.path === `/api/recipes/${BREAD}/history/${versions[2].commit}` && r.query.diff === 'true'));
    // back to the list, with the focus on the version that was open
    await sheet.getByRole('button', { name: 'All versions' }).click();
    await page.waitForFunction(() => document.activeElement && document.activeElement.classList.contains('history-row'));
    assert.equal(await page.evaluate(() => document.activeElement.dataset.commit), versions[2].commit);
    // the current version offers no Restore either
    await sheet.locator('.history-row').first().click();
    await sheet.getByRole('button', { name: 'Show changes' }).waitFor();
    assert.equal(await sheet.getByRole('button', { name: 'Restore this version' }).count(), 0);
  }));

test('older versions page in with "Show older versions"', () =>
  withPage({ hash: '#/r/bread' }, async ({ page, stub }) => {
    const now = stub.recipes.get(BREAD).cook_source;
    const many = Array.from({ length: 35 }, (_, i) => ({ source: i === 34 ? now : now.replace('Bread', 'Bread ' + i), subject: 'edit ' + i }));
    stub.setHistory(BREAD, many);
    const sheet = await openHistory(page);
    assert.equal(await sheet.locator('.history-row').count(), 30);
    await sheet.getByRole('button', { name: 'Show older versions' }).click();
    await page.waitForFunction(() => document.querySelectorAll('.history-row').length === 35);
    const reqs = await waitForRequests(stub, 'GET', `/api/recipes/${BREAD}/history`, 2);
    assert.equal(reqs[1].query.before, stub.histories.get(BREAD)[29].commit);
    assert.equal(await sheet.getByRole('button', { name: 'Show older versions' }).count(), 0);
    assert.equal(await page.evaluate(() => document.activeElement.textContent.includes('edit 4')), true, 'the focus goes to the first older version');
  }));

test('Restore asks first, names the pictures that come back, sends the restore and shows the recipe again', () =>
  withPage({ login: 'alice', hash: '#/r/bread', allowHttp: [404] }, async ({ page, stub }) => {
    const versions = seed(stub, { gone: [GONE] });
    const before = stub.recipes.get(BREAD).blob_sha;
    const sheet = await openHistory(page);
    await sheet.locator('.history-row').nth(1).click();
    await sheet.getByRole('heading', { name: 'Middle Bread', level: 4 }).waitFor();
    assert.match(await sheet.locator('.banner').textContent(), /1 picture of this version is no longer in the collection\. Restoring brings back/);
    // Cancel: nothing is sent
    await sheet.getByRole('button', { name: 'Restore this version' }).click();
    let confirm = page.getByRole('dialog', { name: 'Restore this version?' });
    await confirm.waitFor();
    const text = await confirm.textContent();
    assert.match(text, /“Middle Bread” goes back to the version of/);
    assert.match(text, /saved as a new change, so the current version stays in the history/);
    assert.match(text, /1 picture of that version is brought back with it/);
    await confirm.getByRole('button', { name: 'Cancel' }).click();
    assert.equal(stub.log.filter((r) => r.method === 'POST' && r.path.endsWith('/restore')).length, 0);

    await sheet.getByRole('button', { name: 'Restore this version' }).click();
    confirm = page.getByRole('dialog', { name: 'Restore this version?' });
    await confirm.getByRole('button', { name: 'Restore', exact: true }).click();
    const [req] = await waitForRequests(stub, 'POST', `/api/recipes/${BREAD}/restore`);
    assert.deepEqual(req.body, { commit: versions[1].commit, expected_revision: before });
    assert.equal(req.headers['if-match'], `"${before}"`);
    assert.ok(req.headers['idempotency-key'], 'an idempotency key');
    // the sheet closes and the recipe page shows the restored version
    await page.getByRole('heading', { name: 'Middle Bread', level: 1 }).waitFor();
    assert.equal(await page.getByRole('dialog', { name: 'History' }).count(), 0);
    assert.match(await page.locator('.toast').first().textContent(), /Restored the version of .*1 picture brought back\./);
    // the history now starts with the restore
    const sheet2 = await (async () => {
      await page.getByRole('button', { name: 'More actions' }).click();
      await page.getByRole('menuitem', { name: 'History' }).click();
      const s = page.getByRole('dialog', { name: 'History' });
      await s.locator('.history-row').first().waitFor();
      return s;
    })();
    assert.match(await sheet2.locator('.history-row').first().textContent(), /Current.*alice.*Restore recipe: Middle Bread \(version from 2026-10-15\)/s);
    assert.equal(await sheet2.locator('.history-row').count(), 4);
  }));

test('a version with lost pictures: Restore asks again and sends drop_missing_pictures', () =>
  withPage({ login: 'alice', hash: '#/r/bread', allowHttp: [404, 422] }, async ({ page, stub }) => {
    const versions = seed(stub, { lost: [LOST] });
    const sheet = await openHistory(page);
    await sheet.locator('.history-row').nth(1).click();
    await sheet.getByRole('button', { name: 'Restore this version' }).click();
    await page.getByRole('dialog', { name: 'Restore this version?' }).getByRole('button', { name: 'Restore', exact: true }).click();
    const lost = page.getByRole('dialog', { name: 'Some pictures are lost' });
    await lost.waitFor();
    assert.match(await lost.textContent(), /1 picture of this version is no longer anywhere in the recipe repository\. Restore the version without it\?/);
    await lost.getByRole('button', { name: 'Restore without them' }).click();
    const reqs = await waitForRequests(stub, 'POST', `/api/recipes/${BREAD}/restore`, 2);
    assert.equal(reqs[0].body.drop_missing_pictures, undefined);
    assert.deepEqual(reqs[1].body, { commit: versions[1].commit, expected_revision: reqs[0].body.expected_revision, drop_missing_pictures: true });
    assert.notEqual(reqs[1].headers['idempotency-key'], reqs[0].headers['idempotency-key'], 'a different request, a different key');
    await page.getByRole('heading', { name: 'Middle Bread', level: 1 }).waitFor();
    assert.doesNotMatch(stub.recipes.get(BREAD).cook_source, /cdcdcd/, 'the reference was left out');
    assert.match(await page.locator('.toast').first().textContent(), /1 lost picture left out/);
  }));

test('a recipe changed meanwhile: Restore says so and offers Reload', () =>
  withPage({ login: 'alice', hash: '#/r/bread', allowHttp: [409] }, async ({ page, stub }) => {
    seed(stub);
    const sheet = await openHistory(page);
    await sheet.locator('.history-row').nth(2).click();
    await sheet.getByRole('button', { name: 'Restore this version' }).waitFor();
    // someone else saves in the meantime
    const d = stub.recipes.get(BREAD);
    stub.recipes.set(BREAD, { ...d, blob_sha: 'f'.repeat(40) });
    await sheet.getByRole('button', { name: 'Restore this version' }).click();
    await page.getByRole('dialog', { name: 'Restore this version?' }).getByRole('button', { name: 'Restore', exact: true }).click();
    const banner = sheet.locator('.banner-error');
    await banner.waitFor();
    assert.match(await banner.textContent(), /Not restored.*changed by someone else since you opened it/s);
    assert.equal(await sheet.getByRole('button', { name: 'Reload' }).count(), 1);
    assert.equal(await sheet.getByRole('button', { name: 'Restore this version' }).isEnabled(), true);
  }));

test('the History sheet works at phone width without sideways scrolling', () =>
  withPage({ login: 'alice', hash: '#/r/bread', viewport: { width: 360, height: 740 } }, async ({ page, stub }) => {
    seed(stub);
    const sheet = await openHistory(page);
    const fits = () => page.evaluate(() => {
      const d = document.querySelector('dialog.history-sheet');
      const body = d.querySelector('.dialog-body');
      return d.getBoundingClientRect().width <= window.innerWidth + 0.5 && body.scrollWidth <= body.clientWidth + 1;
    });
    assert.equal(await fits(), true, 'the list fits');
    await sheet.locator('.history-row').nth(2).click();
    await sheet.getByRole('button', { name: 'Show changes' }).click();
    await sheet.locator('pre.history-diff').waitFor();
    assert.equal(await fits(), true, 'a version with its changes fits');
    const restore = sheet.getByRole('button', { name: 'Restore this version' });
    const box = await restore.boundingBox();
    assert.ok(box && box.x >= 0 && box.x + box.width <= 360, 'Restore is on screen');
  }));
