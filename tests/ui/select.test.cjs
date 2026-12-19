'use strict';
// Home's select mode (views/home.js "Select", views/home-select.js): checkboxes on the cards, the
// bar (count, Select all across pages, Clear, Export, Remove, Done), the Remove dialog as the
// server's preview (warnings, the download, the confirm button that names the count, the 409 and
// "Check again"), and the Import page's "Remove the sample recipes" link.
const { test, after } = require('node:test');
const { withPage, closeBrowser, assert } = require('./lib/harness.cjs');
const { detailFromSource } = require('./lib/stub-server.cjs');
after(closeBrowser);

const PASTA = '4380bdd6-9afa-53d0-b469-947a22366a98';
const BREAD = '0e2a9b71-8c6d-5cd5-9b75-116c4a2a1fe8';
const bar = (page) => page.getByRole('region', { name: 'Selected recipes' });
const removeRequests = (stub) => stub.requests('POST', '/api/remove').filter((r) => r.path === '/api/remove');

/** `n` recipes `Many 001` … tagged `tag`. */
function addMany(stub, n, tag = 'bulk') {
  for (let i = 1; i <= n; i++) {
    const k = String(i).padStart(3, '0');
    stub.addRecipe(detailFromSource({ id: `many-${k}`, path: `many-${k}.cook`, slug: `many-${k}`, blob_sha: 'b' + k },
      `---\ntitle: Many ${k}\ntags: [${tag}]\n---\n\nStir @water{1%l}.\n`));
  }
}

test('select mode: a checkbox on every card, the card is no link, the bar counts, Done gives the links back', () =>
  withPage({ login: 'alice' }, async ({ page }) => {
    await page.locator('.recipe-card').first().waitFor();
    assert.equal(await bar(page).isVisible(), false);
    const select = page.getByRole('button', { name: 'Select recipes', exact: true });
    // an icon with no words on the page: the name is the tooltip and the accessible name
    assert.equal(await select.textContent(), '');
    assert.equal(await select.getAttribute('title'), 'Select recipes');
    await select.click();
    await bar(page).waitFor();
    assert.equal(await select.isVisible(), false, 'the bar replaces the Select button');
    assert.ok(await page.evaluate(() => document.activeElement.textContent === 'Done'), 'focus moves to the bar');
    assert.equal(await bar(page).getByRole('status').textContent(), 'No recipes selected');
    assert.equal(await page.getByRole('checkbox').count(), 3);
    assert.equal(await page.locator('.recipe-card[href]').count(), 0, 'no card is a link while selecting');
    for (const name of ['Export', 'Remove', 'Clear']) assert.equal(await bar(page).getByRole('button', { name }).isDisabled(), true, name);
    assert.equal(await bar(page).getByRole('button', { name: 'Select all 3' }).isEnabled(), true);

    // a click on the card ticks its box and leaves the page where it is
    await page.locator('.recipe-card', { hasText: 'Garlic Pasta' }).click();
    assert.equal(await page.getByRole('checkbox', { name: 'Garlic Pasta' }).isChecked(), true);
    assert.match(await page.evaluate(() => location.hash), /^(#\/)?$/, 'still on Home');
    assert.equal(await bar(page).getByRole('status').textContent(), '1 recipe selected');
    // by keyboard: Tab from the bar reaches the boxes, Space ticks one
    await page.getByRole('checkbox', { name: 'Bread' }).focus();
    await page.keyboard.press('Space');
    assert.equal(await bar(page).getByRole('status').textContent(), '2 recipes selected');
    assert.equal(await page.locator('li.is-selected').count(), 2);
    // the selection stays while the search changes
    await page.fill('#q', 'bread');
    await page.waitForFunction(() => document.querySelectorAll('.recipe-card').length === 1);
    assert.equal(await page.getByRole('checkbox', { name: 'Bread' }).isChecked(), true);
    assert.equal(await bar(page).getByRole('status').textContent(), '2 recipes selected');
    await page.fill('#q', '');
    await page.waitForFunction(() => document.querySelectorAll('.recipe-card').length === 3);
    await bar(page).getByRole('button', { name: 'Clear' }).click();
    assert.equal(await bar(page).getByRole('status').textContent(), 'No recipes selected');
    assert.equal(await page.locator('li.is-selected').count(), 0);

    await bar(page).getByRole('button', { name: 'Done' }).click();
    assert.equal(await bar(page).isVisible(), false);
    assert.equal(await page.getByRole('checkbox').count(), 0);
    assert.equal(await page.locator('.recipe-card[href]').count(), 3);
    assert.ok(await page.evaluate(() => document.activeElement.getAttribute('aria-label') === 'Select recipes'), 'focus returns to Select recipes');
    await page.getByRole('link', { name: /^Garlic Pasta/ }).click();
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
  }));

test('select all takes every recipe matching the search and filters, also beyond the first page', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    addMany(stub, 230);
    await page.reload();
    await page.locator('.recipe-card').first().waitFor();
    assert.equal(await page.locator('.recipe-card').count(), 100, 'Home shows the first 100');
    await page.getByRole('button', { name: 'Select recipes', exact: true }).click();
    await bar(page).getByRole('button', { name: 'Select all 233' }).click();
    await bar(page).getByText('233 recipes selected').waitFor();
    const pages = stub.requests('GET', '/api/recipes').filter((r) => r.path === '/api/recipes' && r.query.limit === '200');
    assert.deepEqual(pages.map((r) => r.query.offset), ['0', '200']);
    assert.equal(await page.locator('li.is-selected').count(), 100, 'every card on screen is ticked');

    // with a filter: only the recipes that match
    await bar(page).getByRole('button', { name: 'Clear' }).click();
    await page.goto('/#/?tags=baking');
    await page.waitForFunction(() => document.querySelectorAll('.recipe-card').length === 1);
    assert.equal(await bar(page).isVisible(), true, 'select mode stays while the filters change');
    await bar(page).getByRole('button', { name: 'Select all 1' }).click();
    await bar(page).getByText('1 recipe selected').waitFor();
    const last = stub.requests('GET', '/api/recipes').filter((r) => r.path === '/api/recipes' && r.query.limit === '200').at(-1);
    assert.equal(last.query.tags || last.query.tag, 'baking');
  }));

test('export downloads the archive of the chosen recipes; a visitor who may not remove gets no Remove', () =>
  withPage({}, async ({ page, stub }) => {
    await page.locator('.recipe-card').first().waitFor();
    await page.getByRole('button', { name: 'Select recipes', exact: true }).click();
    assert.equal(await bar(page).getByRole('button', { name: 'Remove' }).count(), 0, 'reading is open, removing is not');
    await page.getByRole('checkbox', { name: 'Bread' }).check();
    await page.getByRole('checkbox', { name: 'Old Soup' }).check();
    const [download] = await Promise.all([page.waitForEvent('download'), bar(page).getByRole('button', { name: 'Export' }).click()]);
    assert.equal(download.suggestedFilename(), 'simmer-recipes-20261210-120000.zip');
    assert.equal(stub.exports.length, 1);
    assert.deepEqual([...stub.exports[0]].sort(), [BREAD, '855de33a-5133-54b2-ba9b-cb10a878bf9b'].sort());
    await page.getByText('2 recipes downloaded.').waitFor();
  }));

test('remove: the dialog is the preview with its warnings; confirming removes, leaves select mode and shows the list again', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    // toast uses bread as an ingredient; a variation of pasta stays too
    stub.addRecipe(detailFromSource({ id: 'toast-1', path: 'toast.cook', slug: 'toast' }, '---\ntitle: Toast\n---\n\nSlice @./bread{1%loaf}.\n'));
    stub.addRecipe(detailFromSource({ id: 'pasta-2', path: 'pasta-2.cook', slug: 'pasta-2' }, `---\ntitle: Quick Pasta\nadapted_from: ${PASTA}\n---\n\nBoil @water{2%l}.\n`));
    await page.reload();
    await page.locator('.recipe-card').first().waitFor();
    await page.getByRole('button', { name: 'Select recipes', exact: true }).click();
    await page.getByRole('checkbox', { name: 'Bread' }).check();
    await page.getByRole('checkbox', { name: 'Garlic Pasta' }).check();
    await bar(page).getByRole('button', { name: 'Remove' }).click();
    const d = page.getByRole('dialog', { name: 'Remove 2 recipes?' });
    await d.waitFor();
    const confirm = d.getByRole('button', { name: 'Remove 2 recipes' });
    await confirm.waitFor();
    assert.deepEqual(await d.getByRole('list', { name: 'Recipes to remove' }).locator('.remove-title').allTextContents(), ['Bread', 'Garlic Pasta']);
    assert.match(await d.textContent(), /Toast uses Bread as an ingredient\./);
    assert.match(await d.textContent(), /Quick Pasta is a variation of Garlic Pasta\./);
    assert.ok(await page.evaluate(() => document.activeElement.textContent === 'Cancel'), 'Cancel has the focus');
    assert.equal(removeRequests(stub).length, 1);
    assert.equal(removeRequests(stub)[0].body.preview, true);
    assert.equal(stub.recipes.size, 5, 'a preview removes nothing');

    // "Download these first": the archive of what would go
    const [download] = await Promise.all([page.waitForEvent('download'), d.getByRole('button', { name: 'Download these first' }).click()]);
    assert.ok(download.suggestedFilename().endsWith('.zip'));
    assert.deepEqual([...stub.exports.at(-1)].sort(), [BREAD, PASTA].sort());

    await confirm.click();
    await page.getByText('2 recipes removed.').waitFor();
    await d.waitFor({ state: 'detached' });
    const sent = removeRequests(stub).at(-1);
    assert.ok(sent.body.preview_token && !sent.body.preview);
    assert.ok(sent.headers['idempotency-key'], 'the removal carries an Idempotency-Key');
    assert.equal(stub.recipes.has(BREAD) || stub.recipes.has(PASTA), false);
    await page.waitForFunction(() => document.querySelectorAll('.recipe-card').length === 3);
    assert.deepEqual(await page.locator('.recipe-card h2').allTextContents(), ['Old Soup', 'Quick Pasta', 'Toast']);
    assert.equal(await bar(page).isVisible(), false, 'select mode ended');
    assert.equal(await page.locator('.recipe-card[href]').count(), 3);
  }));

test('remove: a change after the preview is shown, and Check again previews anew', () =>
  withPage({ login: 'alice', allowHttp: [409] }, async ({ page, stub }) => {
    await page.locator('.recipe-card').first().waitFor();
    await page.getByRole('button', { name: 'Select recipes', exact: true }).click();
    await page.getByRole('checkbox', { name: 'Bread' }).check();
    await bar(page).getByRole('button', { name: 'Remove' }).click();
    const d = page.getByRole('dialog');
    await d.getByRole('button', { name: 'Remove 1 recipe' }).waitFor();
    // someone edits the bread meanwhile
    stub.recipes.get(BREAD).blob_sha = 'edited-elsewhere';
    await d.getByRole('button', { name: 'Remove 1 recipe' }).click();
    await d.getByText('The recipes changed since this list was made').waitFor();
    assert.match(await d.textContent(), /Bread \(bread\.cook\) was changed\./);
    assert.match(await d.textContent(), /Nothing was removed\./);
    assert.equal(await d.getByRole('button', { name: 'Remove 1 recipe' }).isDisabled(), true);
    assert.equal(stub.recipes.has(BREAD), true);
    await d.getByRole('button', { name: 'Check again' }).click();
    await d.getByRole('button', { name: 'Remove 1 recipe' }).waitFor();
    await page.waitForFunction(() => !document.querySelector('dialog button.btn-danger').disabled);
    await d.getByRole('button', { name: 'Remove 1 recipe' }).click();
    await page.getByText('1 recipe removed.').waitFor();
    assert.equal(stub.recipes.has(BREAD), false);
  }));

test('the Import page offers to remove the sample recipes: Home in select mode with all of them chosen, nothing removed before the confirm', () =>
  withPage({ login: 'alice', hash: '#/import' }, async ({ page, stub }) => {
    addMany(stub, 12, 'sample');
    const link = page.getByRole('link', { name: 'Remove the sample recipes' });
    await link.click();
    await bar(page).getByText('12 recipes selected').waitFor();
    assert.match(await page.evaluate(() => location.hash), /tags=sample/);
    assert.equal(await page.locator('.recipe-card').count(), 12);
    assert.equal(await page.locator('li.is-selected').count(), 12);
    assert.equal(removeRequests(stub).length, 0, 'nothing is asked of the server before Remove');
    await bar(page).getByRole('button', { name: 'Remove' }).click();
    const d = page.getByRole('dialog', { name: 'Remove 12 recipes?' });
    await d.getByRole('button', { name: 'Remove 12 recipes' }).click();
    await page.getByText('12 recipes removed.').waitFor();
    assert.equal(stub.recipes.size, 3);
    // the address loses `select=` and the list shows what is left with the tag: nothing
    await page.waitForFunction(() => !location.hash.includes('select='));
    await page.getByRole('heading', { name: 'No recipes with these filters' }).waitFor();
  }));

test('the samples link is only for a visitor who may remove', () =>
  withPage({ login: 'alice', hash: '#/import', stub: { access: { levels: { remove: 'admin' } } } }, async ({ page }) => {
    await page.getByRole('button', { name: 'Add the sample recipes' }).waitFor();
    assert.equal(await page.getByRole('link', { name: 'Remove the sample recipes' }).count(), 0);
  }));

test('select mode on a phone in the dark: the bar wraps, nothing scrolls sideways', () =>
  withPage({ login: 'alice', viewport: { width: 360, height: 740 }, colorScheme: 'dark' }, async ({ page }) => {
    await page.locator('.recipe-card').first().waitFor();
    await page.getByRole('button', { name: 'Select recipes', exact: true }).click();
    await page.getByRole('checkbox', { name: 'Bread' }).check();
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= 360), 'no sideways scroll');
    const box = await bar(page).boundingBox();
    assert.ok(box.x >= 0 && box.x + box.width <= 360, JSON.stringify(box));
    // the box keeps a full tap target
    const pick = await page.locator('.recipe-pick').first().boundingBox();
    assert.ok(pick.width >= 44 && pick.height >= 44, JSON.stringify(pick));
  }));

test('Escape leaves select mode like Done; with the Remove dialog open it closes only the dialog', () =>
  withPage({ login: 'alice', admin: true }, async ({ page }) => {
    await page.locator('.recipe-card').first().waitFor();
    await page.getByRole('button', { name: 'Select recipes', exact: true }).click();
    await bar(page).waitFor();
    await page.getByRole('checkbox').first().check();
    // a dialog takes Escape first
    await bar(page).getByRole('button', { name: 'Remove' }).click();
    await page.locator('dialog[open]').waitFor();
    await page.keyboard.press('Escape');
    await page.locator('dialog[open]').waitFor({ state: 'detached' });
    assert.equal(await bar(page).isVisible(), true, 'select mode stays when Escape closed the dialog');
    assert.equal(await page.locator('li.is-selected').count(), 1);
    // from the search field Escape is the field's
    await page.locator('input[type=search]').first().focus();
    await page.keyboard.press('Escape');
    assert.equal(await bar(page).isVisible(), true);
    // anywhere else it is Done
    await page.getByRole('checkbox').first().focus();
    await page.keyboard.press('Escape');
    assert.equal(await bar(page).isVisible(), false);
    assert.equal(await page.getByRole('checkbox').count(), 0);
    assert.equal(await page.locator('.recipe-card[href]').count(), 3);
    assert.ok(await page.evaluate(() => document.activeElement.getAttribute('aria-label') === 'Select recipes'), 'focus returns to Select recipes');
  }));
