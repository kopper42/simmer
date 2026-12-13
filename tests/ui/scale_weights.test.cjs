'use strict';
// The Scale sheet by weight (views/recipe-scale.js, src/density.rs): the sheet follows the recipe
// page's "By weight" toggle (localStorage `simmer-weights`, core/weights.js) and has no
// control of its own. Without a target it stays idle; with one, estimates are marked with the volume
// they replace, the disclaimer shows once, unknown ingredients are named, "Look up with AI" where
// smart scaling is offered, and "Save as new recipe" saves a scaled copy as a variation.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { detailFromSource } = require('./lib/stub-server.cjs');
after(closeBrowser);

const CAKE_ID = 'c0ffee00-0000-4000-8000-000000000001';
const CAKE = '---\ntitle: Cake\nservings: 8\n---\n\nMix @flour{2%cups}(sifted), @sugar{1%cup}, @butter{4%oz}, @milk{1%cup}, @salt{1%tsp} and @eggs{2}.\nFold in @spelt flakes{1%cup}.\n';

/** Keep the page's choice in this browser, as the recipe page's switch does (null: never chosen). */
const setPref = (page, pref) => page.evaluate((v) => {
  if (v) localStorage.setItem('simmer-weights', JSON.stringify(v)); else localStorage.removeItem('simmer-weights');
}, pref);

/** Add the cake to the stub, keep the weights choice `pref`, open the cake's page and the Scale sheet. */
async function openCakeScale(page, stub, pref = { on: true, what: 'dry' }) {
  stub.addRecipe(detailFromSource({ id: CAKE_ID, path: 'cake.cook', slug: 'cake' }, CAKE));
  await setPref(page, pref);
  await page.evaluate((id) => { location.hash = '#/r/' + id; }, CAKE_ID);
  await page.getByRole('heading', { name: 'Cake', level: 1 }).waitFor();
  // the recipe page converts itself with the same endpoint (views/recipe-weights.js): let it finish,
  // so the requests counted from here on are the sheet's
  await page.waitForTimeout(150);
  stub.sheetFrom = scaleReqs(stub).length;
  await page.getByRole('button', { name: 'Scale', exact: true }).click();
  const d = page.getByRole('dialog', { name: 'Scale' });
  await d.waitFor();
  return d;
}
const scaleReqs = (stub) => stub.log.filter((r) => r.method === 'POST' && /\/scale$/.test(r.path));
/** The scale requests sent since the Scale sheet was opened (openCakeScale). */
const sheetReqs = (stub) => scaleReqs(stub).slice(stub.sheetFrom || 0);
/** The comparison table as [name, original, scaled (with the line under it), source] rows. */
const cmpRows = (d) => d.locator('table.cmp tbody tr').evaluateAll((trs) => trs.map((tr) => [...tr.cells].map((c) => {
  const box = c.querySelector('input.scale-edit');
  const from = c.querySelector('.scale-from');
  const main = box ? box.value + (c.querySelector('.scale-unit')?.textContent || '') : [...c.childNodes].filter((n) => n.nodeType === 3).map((n) => n.textContent).join('');
  return c.classList.contains('src') ? c.textContent : main + (from ? ` | ${from.textContent}` : '');
})));

/** Choose factor 2 and wait for its result. */
async function factor2(d) {
  await d.getByRole('radio', { name: 'Factor' }).click();
  await d.getByRole('button', { name: '×2' }).click();
  await d.locator('.scale-factor > [aria-hidden="true"]', { hasText: '× 2' }).waitFor();
}

test('without a target the sheet stays idle by weight too; the sheet has no By weight control, only a line that it follows the page', () =>
  withPage({ hash: '#/' }, async ({ page, stub }) => {
    const d = await openCakeScale(page, stub);
    assert.equal(await d.getByRole('radiogroup', { name: 'By weight' }).count(), 0, 'the choice is the page\'s');
    assert.equal(await d.getByRole('button', { name: 'By weight', exact: true }).count(), 0, 'the page\'s toggle is not in the sheet');
    assert.equal(await d.getByRole('radio', { name: 'Dry ingredients' }).count(), 0);
    assert.match(await d.locator('.scale-note').textContent(), /^Scale this recipe by servings, by a factor or to an amount you have\. View only: nothing is saved\.$/);
    assert.equal(await d.locator('.scale-weights-note').textContent(), 'Amounts are by weight, as the recipe page shows them. Liquids stay in ml.');
    // servings unchanged: nothing to show, nothing asked for (the recipe as it is by weight is the page)
    await d.locator('.scale-idle').waitFor();
    assert.equal(await d.locator('.scale-idle').textContent(), 'Change the servings to see the scaled recipe.');
    await page.waitForTimeout(100);
    assert.equal(sheetReqs(stub).length, 0);
    assert.equal(await d.locator('.scale-result').count(), 0);
    // a factor of 1 is idle too
    await d.getByRole('radio', { name: 'Factor' }).click();
    await d.getByLabel('Factor', { exact: true }).fill('1');
    await d.locator('.scale-idle', { hasText: 'A factor of 1 is the recipe as it is.' }).waitFor();
    await page.waitForTimeout(400);
    assert.equal(sheetReqs(stub).length, 0);
  }));

test('a scaled result by weight: estimates say what they replace, the disclaimer shows once, unknown ingredients are named', () =>
  withPage({ hash: '#/' }, async ({ page, stub }) => {
    const d = await openCakeScale(page, stub);
    await factor2(d);
    assert.deepEqual(scaleReqs(stub).at(-1).body, { mode: 'linear', factor: 2, weights: 'dry' });
    const rows = await cmpRows(d);
    const by = Object.fromEntries(rows.map((r) => [r[0], r]));
    assert.deepEqual(by.flour.slice(1), ['2 cups', '500 g | estimated from 4 cups', 'estimate']);
    assert.deepEqual(by.sugar.slice(1), ['1 cup', '400 g | estimated from 2 cup', 'estimate']);
    assert.deepEqual(by.butter.slice(1), ['4 oz', '227 g | from 8 oz', ''], 'exact: no estimate label');
    assert.deepEqual(by.milk.slice(1), ['1 cup', '475 ml | from 2 cup', ''], 'a liquid stays a volume, in ml');
    assert.deepEqual(by.salt.slice(1, 3), ['1 tsp', '2 tsp'], 'too little to weigh');
    assert.deepEqual(by.eggs.slice(1, 3), ['2', '4']);
    assert.deepEqual(by['spelt flakes'].slice(1, 3), ['1 cup', '2 cup']);
    assert.equal(await d.locator('.scale-weight-disclaimer').count(), 1);
    assert.match(await d.locator('.scale-weight-disclaimer').textContent(), /estimates/);
    // logged out: no AI, so the unknown ingredient is simply named
    assert.equal(await d.getByRole('button', { name: 'Look up with AI' }).count(), 0);
    assert.equal(await d.locator('.scale-unknown').textContent(), 'Not in the weight table, so left as written: spelt flakes.');
    // the preview shows the grams with the volume beside them
    const li = d.locator('.scale-preview ul.ingredients li', { hasText: 'flour' });
    assert.match(await li.textContent(), /500 g.*flour.*estimated from 4 cups/s);
  }));

test('"Everything" on the page weighs liquids too in the sheet; with the page as written the sheet reads as before', async () => {
  await withPage({ hash: '#/' }, async ({ page, stub }) => {
    const d = await openCakeScale(page, stub, { on: true, what: 'all' });
    assert.equal(await d.locator('.scale-weights-note').textContent(), 'Amounts are by weight, as the recipe page shows them. Liquids are weighed too.');
    await factor2(d);
    await d.locator('.scale-weight-disclaimer').waitFor();
    assert.deepEqual(scaleReqs(stub).at(-1).body, { mode: 'linear', factor: 2, weights: 'all' });
    const by = Object.fromEntries((await cmpRows(d)).map((r) => [r[0], r]));
    assert.equal(by.flour[2], '500 g | estimated from 4 cups');
    assert.equal(by.milk[2], '490 g | estimated from 2 cup', 'everything: liquids weighed too (the unit as written)');
    assert.equal(by.salt[2], '2 tsp');
    // the target is remembered for the recipe; the weights come from the page again
    await page.keyboard.press('Escape');
    await d.waitFor({ state: 'detached' });
    await page.getByRole('button', { name: 'Scale', exact: true }).click();
    const d2 = page.getByRole('dialog', { name: 'Scale' });
    await d2.locator('.scale-weight-disclaimer').waitFor();
    assert.deepEqual(scaleReqs(stub).at(-1).body, { mode: 'linear', factor: 2, weights: 'all' });
  });
  for (const pref of [null, { on: false, what: 'all' }]) {
    await withPage({ hash: '#/' }, async ({ page, stub }) => {
      const d = await openCakeScale(page, stub, pref);
      await d.locator('.scale-idle').waitFor();
      assert.equal(await d.locator('.scale-weights-note').count(), 0, JSON.stringify(pref));
      await factor2(d);
      assert.deepEqual(scaleReqs(stub).at(-1).body, { mode: 'linear', factor: 2 }, 'no weights sent');
      assert.equal(await d.locator('.scale-weight-disclaimer').count(), 0);
      assert.equal(await d.locator('.scale-from').count(), 0);
    });
  }
});

test('a recipe with nothing to weigh is scaled as written, whatever the page\'s choice', () =>
  withPage({ hash: '#/' }, async ({ page, stub }) => {
    stub.addRecipe(detailFromSource({ id: 'eggs-1', path: 'eggs.cook', slug: 'eggs' }, '---\ntitle: Eggs\nservings: 2\n---\n\nBoil @eggs{4} for ~{8%minutes}.\n'));
    await setPref(page, { on: true, what: 'all' });
    await page.evaluate(() => { location.hash = '#/r/eggs-1'; });
    await page.getByRole('heading', { name: 'Eggs', level: 1 }).waitFor();
    await page.getByRole('button', { name: 'Scale', exact: true }).click();
    const d = page.getByRole('dialog', { name: 'Scale' });
    await d.getByRole('button', { name: 'More servings' }).click();
    await d.locator('.scale-result').waitFor();
    assert.deepEqual(scaleReqs(stub).at(-1).body, { mode: 'linear', servings: 3 });
    assert.equal(await d.locator('.scale-weights-note').count(), 0);
  }));

test('"Look up with AI" asks about the unknown ingredients once, with the wait estimate, and shows the result', () =>
  withPage({ hash: '#/', login: 'alice' }, async ({ page, stub }) => {
    stub.densityAnswers['spelt flakes'] = { density: 0.4, liquid: false };
    const d = await openCakeScale(page, stub);
    await factor2(d);
    const btn = d.getByRole('button', { name: 'Look up with AI' });
    await btn.waitFor();
    assert.match(await d.locator('.scale-lookup').textContent(), /Not in the weight table, so left as written: spelt flakes\./);
    const release = stub.holdScale();
    await btn.click();
    await d.locator('.scale-lookup .busy-line').waitFor();
    const [status] = await waitForRequests(stub, 'GET', '/api/ai/status');
    assert.equal(status.query.task, 'weights');
    release();
    await d.locator('.scale-lookup').waitFor({ state: 'detached' });
    assert.deepEqual(scaleReqs(stub).at(-1).body, { mode: 'linear', factor: 2, weights: 'dry', lookup: true });
    assert.deepEqual(stub.lookups, [['spelt flakes']]);
    const by = Object.fromEntries((await cmpRows(d)).map((r) => [r[0], r]));
    assert.equal(by['spelt flakes'][2], '190 g | estimated from 2 cup');
    assert.equal(await d.locator('.scale-unknown').count(), 0);
    // the cache serves the next request without asking again
    await d.getByRole('button', { name: '×3' }).click();
    await d.locator('.scale-result').filter({ hasText: '285 g' }).waitFor();
    assert.equal(scaleReqs(stub).at(-1).body.lookup, undefined);
    assert.equal(stub.lookups.length, 1);
  }));

test('an ingredient the model cannot place stays as written; without smart scaling there is no lookup', async () => {
  await withPage({ hash: '#/', login: 'alice' }, async ({ page, stub }) => {
    const d = await openCakeScale(page, stub);
    await factor2(d);
    await d.getByRole('button', { name: 'Look up with AI' }).click();
    await d.locator('.scale-unknown', { hasText: 'could not place' }).waitFor();
    assert.equal(await d.locator('.scale-unknown').textContent(), 'The model could not place this ingredient, so it is left as written: spelt flakes.');
    assert.equal(await d.getByRole('button', { name: 'Look up with AI' }).count(), 0, 'no second try from the same result');
  });
  await withPage({ hash: '#/', login: 'alice', stub: { ai: { smart_scale: false } } }, async ({ page, stub }) => {
    const d = await openCakeScale(page, stub);
    await factor2(d);
    await d.locator('.scale-unknown').waitFor();
    assert.equal(await d.getByRole('button', { name: 'Look up with AI' }).count(), 0);
  });
});

test('"Refine with AI" by weight sends the page\'s weights with the AI request', () =>
  withPage({ hash: '#/', login: 'alice' }, async ({ page, stub }) => {
    const d = await openCakeScale(page, stub);
    await factor2(d);
    await d.getByRole('button', { name: 'Refine with AI' }).click();
    await d.locator('.scale-result h3', { hasText: 'Refined with AI' }).waitFor();
    assert.deepEqual(scaleReqs(stub).at(-1).body, { mode: 'ai', factor: 2, weights: 'dry' });
    assert.equal(await d.locator('.scale-weight-disclaimer').count(), 1);
  }));

test('"Save as new recipe" from a scaled result by weight opens the editor with the grams, as a variation of the recipe', () =>
  withPage({ hash: '#/', login: 'alice' }, async ({ page, stub }) => {
    const d = await openCakeScale(page, stub);
    await factor2(d);
    await d.locator('.scale-weight-disclaimer').waitFor();
    await d.getByRole('button', { name: 'Save as new recipe' }).click();
    await page.getByRole('heading', { name: 'New recipe' }).waitFor();
    assert.equal(await page.inputValue('input[name=title]'), 'Cake (scaled, by weight)');
    const body = await page.inputValue('textarea[name=body]');
    assert.match(body, /@flour\{500%g\}\(4 cups, sifted\)/);
    assert.match(body, /@butter\{227%g\}[^(]/);
    assert.match(body, /@milk\{475%ml\}/);
    assert.match(body, /@salt\{2%tsp\}/);
    const notice = await page.locator('.draft-notice').textContent();
    assert.match(notice, /This is a scaled copy of “Cake”, by weight\./);
    assert.match(notice, /estimates/, 'the disclaimer goes with the copy');
    await page.locator('.editor-variation', { hasText: 'Cake' }).waitFor();
    await page.locator('form button[type=submit]').click();
    await page.getByRole('heading', { name: 'Cake (scaled, by weight)', level: 1 }).waitFor();
    const post = stub.log.find((r) => r.method === 'POST' && r.path === '/api/recipes');
    assert.equal(post.body.metadata && post.body.metadata.adapted_from, CAKE_ID, JSON.stringify(post.body.metadata));
    assert.match(post.body.body, /@flour\{500%g\}\(4 cups, sifted\)/);
  }));
