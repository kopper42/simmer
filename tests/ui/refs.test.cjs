'use strict';
// References to other recipes (`@./danish-dough{1%batch}`, docs/RECIPE_WARNINGS.md "References"):
// the recipe page, cook mode and the editor's live preview show a reference that resolves as the target
// recipe's title linking to it (ingredient list and step text, with the quantity); one that names
// no recipe shows its path as plain text. The API shape (`reference: {path, id, slug, title}` or
// null, absent on ordinary ingredients) is added to stub details here, as tests/rq_refs.rs proves
// the real server sends it.
const { test, after } = require('node:test');
const { withPage, closeBrowser, assert } = require('./lib/harness.cjs');
const { detailFromSource } = require('./lib/stub-server.cjs');
const { audit } = require('./lib/a11y.cjs');
after(closeBrowser);

const DOUGH_ID = '7d1c0a52-3f4e-4b6a-9c8d-0e1f2a3b4c5d';
const CROISSANT_ID = '8e2d1b63-4a5f-4c7b-8d9e-1f2a3b4c5d6e';
const DOUGH_LINK = { path: 'pastry/danish-dough.cook', id: DOUGH_ID, slug: 'danish-dough', title: 'Danish Dough' };

const dough = () => detailFromSource({ id: DOUGH_ID, path: 'pastry/danish-dough.cook', slug: 'danish-dough', created_at: '2026-11-01T10:00:00Z', commit_sha: 'a'.repeat(40) },
  '---\ntitle: Danish Dough\n---\nMix @flour{500%g} and @butter{250%g}.\n');

/** A recipe with a resolved reference, an unresolved one, an `&` re-use and ordinary ingredients. */
function croissant() {
  const d = detailFromSource({ id: CROISSANT_ID, path: 'pastry/croissant.cook', slug: 'croissant', created_at: '2026-11-01T10:00:00Z', commit_sha: 'b'.repeat(40) }, [
    '---', 'title: Croissants', '---',
    'Roll out @./danish-dough{1%batch} on @flour{50%g}.', '',
    'Fill with @./custard{1%cup}, then brush with more @&./danish-dough{}.', '',
  ].join('\n'));
  // what the server adds (src/service/ref_check.rs link_references)
  const refs = { './danish-dough': DOUGH_LINK, './custard': null };
  for (const i of d.ingredients) if (i.name in refs) i.reference = refs[i.name];
  return d;
}

const ingLines = async (scope) => (await scope.locator('li.ingredient').allTextContents()).map((t) => t.replace(/\s+/g, ' ').trim());

test('recipe page: a reference is the target title linking to it, with its amount; an unresolved one is its path as text', () =>
  withPage({ hash: '#/' }, async ({ page, stub }) => {
    stub.addRecipe(dough());
    stub.addRecipe(croissant());
    await page.evaluate((id) => { location.hash = '#/r/' + id; }, CROISSANT_ID);
    await page.getByRole('heading', { level: 1, name: 'Croissants' }).waitFor();

    const list = page.locator('ul.ingredients');
    // the `&` re-use of the dough is not listed a second time
    assert.deepEqual(await ingLines(list), ['1 batch Danish Dough', '50 g flour', '1 cup ./custard']);
    const inList = list.getByRole('link', { name: 'Danish Dough' });
    assert.equal(await inList.count(), 1);
    assert.equal(await inList.getAttribute('href'), '#/r/' + DOUGH_ID);
    // the unresolved reference is plain text, not a link
    assert.equal(await list.getByRole('link').count(), 1);
    assert.equal(await list.locator('li.ingredient').nth(2).locator('a').count(), 0);
    // the checkbox of the line is still named by the whole line
    assert.equal(await list.getByRole('checkbox', { name: '1 batch Danish Dough' }).count(), 1);

    // the steps: the chip keeps the amount and links the title; the `&` re-use links too
    const steps = page.locator('ol.steps');
    assert.match((await steps.locator('li').nth(0).textContent()).replace(/\s+/g, ' '), /Roll out 1 batch Danish Dough on 50 g flour\./);
    const chip = steps.locator('li').nth(0).locator('.chip-ing').first();
    assert.equal(await chip.locator('.chip-qty').textContent(), '1 batch');
    assert.equal(await chip.getByRole('link', { name: 'Danish Dough' }).getAttribute('href'), '#/r/' + DOUGH_ID);
    assert.match((await steps.locator('li').nth(1).textContent()).replace(/\s+/g, ' '), /Fill with 1 cup \.\/custard, then brush with more Danish Dough\./);
    assert.equal(await steps.locator('li').nth(1).getByRole('link').count(), 1, 'the unresolved ./custard is no link');
    assert.equal(await steps.locator('li').nth(1).locator('.chip-ing').first().textContent(), '1 cup ./custard');

    // following the link opens the referenced recipe
    await inList.click();
    await page.getByRole('heading', { level: 1, name: 'Danish Dough' }).waitFor();
    assert.equal(await page.evaluate(() => location.hash), '#/r/' + DOUGH_ID);
  }));

test('cook mode: the step and its ingredients link the referenced recipe', () =>
  withPage({ hash: '#/' }, async ({ page, stub }) => {
    stub.addRecipe(dough());
    stub.addRecipe(croissant());
    await page.evaluate((id) => { location.hash = '#/r/' + id + '/cook'; }, CROISSANT_ID);
    await page.getByRole('heading', { level: 1, name: 'Croissants' }).waitFor();
    const text = page.locator('.cook-text');
    assert.equal(await text.getByRole('link', { name: 'Danish Dough' }).getAttribute('href'), '#/r/' + DOUGH_ID);
    const forStep = page.getByRole('region', { name: 'For this step' });
    assert.deepEqual(await ingLines(forStep), ['1 batch Danish Dough', '50 g flour']);
    assert.equal(await forStep.getByRole('link', { name: 'Danish Dough' }).count(), 1);
  }));

test('recipe page with references: generic accessibility checks, light and dark, phone and desktop', async () => {
  for (const phone of [false, true]) {
    await withPage({ hash: '#/', viewport: phone ? { width: 360, height: 740 } : { width: 1280, height: 800 }, context: phone ? { hasTouch: true } : {} }, async ({ page, stub }) => {
      stub.addRecipe(dough());
      stub.addRecipe(croissant());
      await page.evaluate((id) => { location.hash = '#/r/' + id; }, CROISSANT_ID);
      await page.getByRole('heading', { level: 1, name: 'Croissants' }).waitFor();
      await page.waitForTimeout(150);
      const problems = [];
      for (const scheme of ['light', 'dark']) {
        await page.emulateMedia({ colorScheme: scheme });
        await page.waitForTimeout(150); // colour transitions end
        problems.push(...(await audit(page, { targets: phone })).map((x) => `${scheme}: ${x}`));
      }
      assert.deepEqual(problems, []);
      // the link in the chip is reachable from the keyboard and shows a focus ring
      const chipLink = page.locator('ol.steps .chip-ing a').first();
      for (let k = 0; k < 60 && !(await chipLink.evaluate((a) => a === document.activeElement)); k++) await page.keyboard.press('Tab');
      assert.ok(await chipLink.evaluate((a) => a === document.activeElement), 'Tab reaches the link in the step');
      assert.notEqual(await chipLink.evaluate((a) => getComputedStyle(a).outlineStyle), 'none');
    });
  }
});

