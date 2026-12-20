'use strict';
// Recipes on a shopping list (docs/SHOPPING_LISTS.md sections 3.1 and 3.3, docs/SHOPPING_API.md
// "Recipes on a list"): "Add to list" on the recipe page and its preview dialog, rescale, remove,
// refresh and the highlight of a recipe's lines on the list page, the undo of a deleted line
// (restore), and "Where foods go" on the staples page. Against tests/ui/lib/stub-shopping.cjs
// seeded with ADD_SAMPLE (Garlic Pasta offers a line of every kind) or SAMPLE.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { detailFromSource } = require('./lib/stub-server.cjs');
const { ON, SAMPLE, ADD_SAMPLE, OFFERS } = require('./lib/stub-shopping.cjs');
after(closeBrowser);

const PASTA_ID = '4380bdd6-9afa-53d0-b469-947a22366a98';
const STUB = { shopping: ON, shoppingSeed: ADD_SAMPLE };
const settle = (page) => page.waitForTimeout(100);
const dlg = (page) => page.getByRole('dialog', { name: 'Add to shopping list' });
const item = (page, id) => dlg(page).locator(`.shop-add-item[data-line-id="${id}"]`);
const previews = (stub) => stub.log.filter((r) => r.method === 'POST' && /\/preview$/.test(r.path));
const commits = (stub) => stub.log.filter((r) => r.method === 'POST' && /\/lists\/[^/]+\/recipes$/.test(r.path));
const focused = (page) => page.evaluate(() => { const a = document.activeElement; return a && (a.dataset.fkey || a.getAttribute('aria-label') || a.name || a.textContent.trim()); });

/** Open the recipe page and the dialog; wait for the first preview. */
async function openDialog(page, stub, hash = '#/r/garlic-pasta') {
  if (hash) await page.locator('.recipe-actions').first().waitFor();
  await page.getByRole('button', { name: 'Add to list' }).click();
  await dlg(page).waitFor();
  await dlg(page).locator('.shop-add-items').first().waitFor();
  await page.waitForFunction(() => !document.querySelector('.shop-add-lines.is-updating'));
}

/** A recipe without numeric servings, with a reference whose amount cannot become servings. */
function addSauceRecipes(stub) {
  const base = (id, path) => ({ id, path, slug: path.replace(/\.cook$/, ''), created_at: '2026-11-01T10:00:00Z', commit_sha: 'c'.repeat(40) });
  stub.addRecipe(detailFromSource(base('sauce-1', 'tomato-sauce.cook'), '---\ntitle: Tomato Sauce\nservings: 4\n---\n\nSimmer @tomatoes{800%g} with @garlic{2%cloves}.\n'));
  stub.addRecipe(detailFromSource(base('pizza-1', 'pizza.cook'), '---\ntitle: Pizza night\n---\n\nTop @dough{1%ball} with @./tomato-sauce{1%jar} and @mozzarella{200%g}.\n'));
  stub.seedShopping({ offers: { 'pizza-1': [
    { name: 'dough', amount: 1, unit: 'ball' },
    { name: 'tomato sauce', amount: 1, unit: 'jar', reference: { path: 'tomato-sauce.cook', title: 'Tomato Sauce', needs_servings: true } },
    { name: 'mozzarella', amount: 200, unit: 'g' },
  ] } });
}

// ---- the button ------------------------------------------------------------------------------------------

test('"Add to list" shows only with the switch on and shopping_write; it comes with a login', () =>
  withPage({ hash: '#/r/garlic-pasta', login: 'alice' }, async ({ page }) => {
    await page.locator('.recipe-actions').waitFor();
    assert.equal(await page.getByRole('button', { name: 'Add to list' }).count(), 0, 'switch off');
  }).then(() => withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: { ...STUB, access: { levels: { shopping_write: 'admin' } } } }, async ({ page }) => {
    await page.locator('.recipe-actions').waitFor();
    assert.equal(await page.getByRole('button', { name: 'Add to list' }).count(), 0, 'shopping_read only');
  })).then(() => withPage({ hash: '#/r/garlic-pasta', stub: STUB }, async ({ page }) => {
    await page.locator('.recipe-actions').waitFor();
    assert.equal(await page.getByRole('button', { name: 'Add to list' }).count(), 0, 'not logged in');
    // logging in (here through the API, then the session is read again) brings it, in place
    await page.evaluate(async () => {
      const csrf = (await (await fetch('/api/me')).json()).csrf;
      await fetch('/api/login', { method: 'POST', headers: { 'content-type': 'application/json', 'x-csrf-token': csrf || '' }, body: JSON.stringify({ uid: 'alice', password: 'pw' }) });
      return import('/assets/js/core/api.js').then((m) => m.loadSession());
    });
    await page.getByRole('button', { name: 'Add to list' }).waitFor();
  })).then(() => withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: STUB }, async ({ page }) => {
    const btn = page.getByRole('button', { name: 'Add to list' });
    await btn.waitFor();
    // beside Scale, labelled, in the plain row of a recipe without a picture
    const order = await page.locator('.recipe-actions > *').evaluateAll((xs) => xs.map((x) => x.getAttribute('aria-label') || x.textContent.trim()));
    assert.deepEqual(order.slice(0, 3), ['Cook', 'Scale', 'Add to list']);
    assert.equal(await btn.textContent(), 'Add to list');
    assert.equal(await btn.getAttribute('title'), 'Add to list');
    // quieter than Cook: not a primary button
    assert.equal(await btn.evaluate((b) => b.classList.contains('btn-primary')), false);
  })));

test('under a picture and on a phone the cart is icon only beside Cook, and the header gets no taller', () =>
  withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: { ...STUB, pictures: true } }, async ({ page }) => {
    const btn = page.getByRole('button', { name: 'Add to list' });
    await btn.waitFor();
    const [cook, scale, cart] = await Promise.all(['.recipe-cook', '.recipe-actions .btn:nth-child(2)', '.recipe-shop'].map((s) => page.locator(s).boundingBox()));
    assert.ok(Math.abs(cook.y - cart.y) < 2 && Math.abs(scale.y - cart.y) < 2, 'Cook, Scale and the cart share a row under the picture');
    assert.ok(cart.width <= 44, 'icon only: ' + cart.width);
    assert.equal(await page.locator('.recipe-shop > span').isVisible(), false);
    // two carts on this page: the one that adds has a plus, the top bar's (which opens the list) is plain
    assert.equal(await page.locator('.recipe-shop svg').getAttribute('data-icon'), 'cart-plus');
    assert.equal(await page.locator('.topbar .shop-link svg').getAttribute('data-icon'), 'cart');
  }).then(() => withPage({ hash: '#/r/bread', login: 'alice', stub: STUB, viewport: { width: 390, height: 844 }, context: { hasTouch: true } }, async ({ page }) => {
    const btn = page.getByRole('button', { name: 'Add to list' });
    await btn.waitFor();
    const cook = await page.locator('.recipe-cook').boundingBox();
    const cart = await btn.boundingBox();
    assert.ok(Math.abs(cook.y - cart.y) < 2, 'the cart sits beside Cook');
    assert.ok(cart.width >= 44 && cart.height >= 44, 'a 44px target');
    // the row is as tall as without the cart: Scale, Ask and the More menu on the second row
    const scale = await page.getByRole('button', { name: 'Scale' }).boundingBox();
    assert.ok(scale.y > cook.y + cook.height - 1);
    const more = await page.getByRole('button', { name: 'More actions' }).boundingBox();
    assert.ok(Math.abs(more.y - scale.y) < 2, 'the menu button shares the second row: no third row');
    for (const w of [390, 320]) {
      await page.setViewportSize({ width: w, height: 700 });
      await settle(page);
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth), 0, 'no sideways scrolling at ' + w);
    }
  })));

// ---- the dialog --------------------------------------------------------------------------------------------

test('the dialog: the list, servings, and every kind of line with its aisle; Add sends the choices; a toast leads to the list', () =>
  withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    await openDialog(page, stub);
    const d = dlg(page);
    // the default list is named, with the other lists that are not archived
    const sel = d.getByRole('combobox', { name: 'Adds to' });
    assert.equal(await sel.locator('option:checked').textContent(), 'Groceries (default)');
    assert.deepEqual(await sel.locator('option').allTextContents(), ['Groceries (default)', 'Costco run']);
    assert.equal(await d.getByRole('spinbutton', { name: 'Servings' }).inputValue(), '4');
    assert.match(await d.locator('.shop-add-amount .hint').textContent(), /The recipe makes 4/);
    assert.deepEqual(previews(stub)[0].body, { recipes: [{ recipe: PASTA_ID, if_present: 'raise', servings: 4 }] });
    // a new line with its aisle
    assert.equal(await item(page, 'r0-l1').locator('.shop-add-text').textContent(), '200 g spaghetti');
    assert.equal(await item(page, 'r0-l1').locator('.shop-add-aisle').textContent(), 'Pasta, rice & grains');
    assert.equal(await d.getByRole('checkbox', { name: '200 g spaghetti' }).isChecked(), true);
    // a merge shows the line before and after
    assert.equal(await item(page, 'r0-l4').locator('.shop-add-merge').textContent(), 'On the list: 1 cup heavy cream →  becomes 1.5 cups heavy cream');
    // kept apart without a question says why
    assert.equal(await item(page, 'r0-l3').locator('.shop-add-apart').textContent(), 'kept apart: the units cannot be added up safely');
    // extra: the food is in the cart already
    assert.equal(await item(page, 'r0-l5').locator('.shop-add-extra').textContent(), 'Already in the cart, so this goes on a new line.');
    // an aisle the AI guessed is marked
    assert.equal(await item(page, 'r0-l6').locator('.shop-add-aisle').textContent(), 'International, AI guess');
    // optional: unticked and marked
    const parm = d.getByRole('checkbox', { name: '30 g parmesan optional' });
    assert.equal(await parm.isChecked(), false);
    // the question at its line, the AI's suggestion preselected and marked
    const q = item(page, 'r0-l2').getByRole('group', { name: /Combine/ });
    assert.equal(await q.getByRole('radio', { name: 'Use “3 onions” suggested by AI' }).isChecked(), true);
    // a reference offers its ingredients
    await item(page, 'r0-l8').getByRole('button', { name: 'Add its ingredients instead' }).waitFor();
    // the staple is left out, in its own group, with one tap to add it back
    const staples = d.getByRole('region', { name: /Staples, left out/ });
    assert.equal(await item(page, 'r0-l9').count(), 0);
    assert.equal(await staples.getByRole('switch', { name: 'Skip staples for this add' }).isChecked(), true);
    assert.equal(await d.getByRole('button', { name: /^Add 7 items$/ }).count(), 1);
    // tick the optional one, add the staple back
    await parm.check();
    await staples.getByRole('button', { name: 'Add kosher salt (1 tsp) back' }).click();
    const salt = d.getByRole('checkbox', { name: '1 tsp kosher salt staple' });
    await salt.waitFor();
    assert.equal(await salt.isChecked(), true);
    assert.equal(await focused(page), 'line:r0-l9', 'the focus goes to the line added back');
    assert.match(await staples.textContent(), /None of the staples is in this recipe/);
    // untick spaghetti
    await d.getByRole('checkbox', { name: '200 g spaghetti' }).uncheck();
    await d.getByRole('button', { name: 'Add 8 items' }).click();
    await d.waitFor({ state: 'detached' });
    const sent = commits(stub)[0].body;
    assert.equal(typeof sent.preview_token, 'string');
    assert.deepEqual({ ...sent, preview_token: 'x' }, {
      recipes: [{ recipe: PASTA_ID, if_present: 'raise', servings: 4 }], preview_token: 'x',
      answers: { 'q1': { use: 'suggestion' } }, exclude: ['r0-l1'], include: ['r0-l7', 'r0-l9'],
      learned: { aisles: [{ food_key: 'tahini', aisle: 'International' }], conversions: [] },
    });
    assert.ok(commits(stub)[0].headers['idempotency-key'], 'with an Idempotency-Key');
    // the toast, with the way to the list
    const t = page.locator('#toasts .toast', { hasText: 'Added to Groceries.' });
    await t.getByRole('button', { name: 'Show list' }).click();
    await page.getByRole('heading', { name: 'Groceries', level: 1 }).waitFor();
    assert.equal(await page.evaluate(() => location.hash), '#/shopping');
    await page.locator('.shop-line', { hasText: 'tahini' }).waitFor();
    assert.equal(await page.locator('.shop-group', { hasText: 'International' }).locator('.shop-line').count(), 1);
    assert.equal(await page.locator('.shop-line', { hasText: '3 onions' }).count(), 1, 'the answer is on the line');
    assert.equal(await page.locator('.shop-line', { hasText: 'spaghetti' }).count(), 0);
    await page.getByRole('region', { name: 'Recipes on this list' }).getByRole('link', { name: 'Garlic Pasta' }).waitFor();
  }));

for (const way of ['apart', 'text']) {
  test(`a question answered with ${way === 'apart' ? '"Keep apart"' : 'a typed text'}`, () =>
    withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: STUB }, async ({ page, stub }) => {
      await openDialog(page, stub);
      const q = item(page, 'r0-l2').getByRole('group', { name: /Combine/ });
      if (way === 'apart') await q.getByRole('radio', { name: 'Keep apart' }).check();
      else {
        await q.getByRole('radio', { name: 'Type it:' }).check();
        const box = q.getByRole('textbox', { name: 'What to buy of onions' });
        assert.equal(await focused(page), 'qtext:q1', 'the focus goes to the box');
        // an empty answer is refused before anything is sent
        await box.fill('');
        await dlg(page).getByRole('button', { name: /^Add \d+ items$/ }).click();
        await dlg(page).locator('.shop-add-msg .banner', { hasText: 'One answer is empty' }).waitFor();
        assert.equal(commits(stub).length, 0);
        assert.equal(await box.getAttribute('aria-invalid'), 'true');
        await box.fill('4 onions');
      }
      await dlg(page).getByRole('button', { name: /^Add \d+ items$/ }).click();
      await dlg(page).waitFor({ state: 'detached' });
      assert.deepEqual(commits(stub)[0].body.answers, { 'q1': way === 'apart' ? { use: 'apart' } : { use: 'text', text: '4 onions' } });
      const onions = stub.shopState().items.get('onions');
      if (way === 'apart') { assert.equal(onions.override_text, null); assert.equal(onions.question, null); }
      else assert.equal(onions.override_text, '4 onions');
    }));
}

test('a reference: its ingredients nested under it, and back to the line; staples of it are left out too', () =>
  withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    await openDialog(page, stub);
    const before = previews(stub).length;
    await item(page, 'r0-l8').getByRole('button', { name: 'Add its ingredients instead' }).click();
    const nested = item(page, 'r0-l8').locator('.shop-add-sub');
    await nested.waitFor();
    assert.deepEqual(previews(stub)[before].body.recipes[0].expand, ['bread.cook']);
    assert.equal(await nested.getByRole('heading', { name: /Bread/ }).textContent(), 'Bread · 1 serving');
    assert.deepEqual(await nested.locator('.shop-add-text').allTextContents(), ['250 g flour', '175 ml water', '3.5 g yeast', '10 g flour']);
    // the reference line itself is replaced (its box cannot be ticked)
    assert.equal(await item(page, 'r0-l8').locator('> .shop-add-row input').isDisabled(), true);
    // the salt of the bread is a staple: in the staples group
    await dlg(page).getByRole('button', { name: 'Add salt (5 g) back' }).waitFor();
    assert.equal(await focused(page), 'unexpand:bread.cook', 'the focus goes to the way back');
    await item(page, 'r0-l8').getByRole('button', { name: 'Add the line “bread” instead' }).click();
    await page.waitForFunction(() => !document.querySelector('.shop-add-sub'));
    assert.equal(previews(stub).at(-1).body.recipes[0].expand, undefined);
    assert.equal(await focused(page), 'expand:bread.cook');
    // expanded once more and committed: the sub-recipe goes on the list under its parent
    await item(page, 'r0-l8').getByRole('button', { name: 'Add its ingredients instead' }).click();
    await item(page, 'r0-l8').locator('.shop-add-sub').waitFor();
    await page.waitForFunction(() => !document.querySelector('.shop-add-lines.is-updating'));
    await dlg(page).getByRole('button', { name: /^Add \d+ items$/ }).click();
    await page.locator('#toasts .toast', { hasText: 'Added to Groceries.' }).getByRole('button', { name: 'Show list' }).click();
    const side = page.getByRole('region', { name: 'Recipes on this list' });
    await side.getByRole('list', { name: 'Added with Garlic Pasta' }).getByRole('link', { name: 'Bread' }).waitFor();
  }));

test('a reference that needs servings asks for them; a recipe without servings is added by factor', () =>
  withPage({ hash: '#/', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    addSauceRecipes(stub);
    await page.evaluate(() => { location.hash = '#/r/pizza'; });
    await page.getByRole('heading', { name: 'Pizza night', level: 1 }).waitFor();
    await openDialog(page, stub, null);
    const d = dlg(page);
    const factor = d.getByRole('spinbutton', { name: 'Factor' });
    assert.equal(await factor.inputValue(), '1');
    assert.equal(await d.getByRole('spinbutton', { name: 'Servings' }).count(), 0);
    assert.deepEqual(previews(stub)[0].body.recipes[0], { recipe: 'pizza-1', if_present: 'raise', factor: 1 });
    const ref = item(page, 'r0-l2');
    await ref.getByRole('button', { name: 'Add its ingredients instead' }).click();
    const serv = ref.getByRole('spinbutton', { name: 'Servings of Tomato Sauce' });
    await serv.waitFor();
    assert.equal(await focused(page), 'refserv:tomato-sauce.cook');
    // empty is refused
    await ref.getByRole('button', { name: 'Add its ingredients' }).click();
    assert.match(await ref.locator('.field-error').textContent(), /above 0/);
    await serv.fill('2');
    await serv.press('Enter');
    await ref.locator('.shop-add-sub').waitFor();
    assert.deepEqual(previews(stub).at(-1).body.recipes[0].expand, [{ path: 'tomato-sauce.cook', servings: 2 }]);
    assert.deepEqual(await ref.locator('.shop-add-sub .shop-add-text').allTextContents(), ['400 g tomatoes', '1 cloves garlic']);
    // a factor: the preview follows
    await factor.fill('2');
    await page.waitForFunction(() => document.querySelector('.shop-add-item[data-line-id="r0-l3"] .shop-add-text')?.textContent === '400 g mozzarella');
    assert.equal(previews(stub).at(-1).body.recipes[0].factor, 2);
    // out of range is marked and not sent
    const n = previews(stub).length;
    await factor.fill('50');
    await settle(page); await page.waitForTimeout(400);
    assert.equal(previews(stub).length, n);
    assert.match(await d.locator('.shop-add-amount .field-error').textContent(), /0.05 to 20/);
  }));

test('a recipe already on the list: "Raise" is the default, "Add a second time" adds another entry', () =>
  withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: { shopping: ON, shoppingSeed: { ...SAMPLE, offers: OFFERS } } }, async ({ page, stub }) => {
    await openDialog(page, stub);
    const box = dlg(page).getByRole('group', { name: 'This recipe is on the list already (8 servings).' });
    const raise = box.getByRole('radio', { name: /Raise it to 12 servings/ });
    assert.equal(await raise.isChecked(), true);
    await box.getByRole('radio', { name: /Add it a second time/ }).check();
    await page.waitForFunction((n) => document.querySelectorAll('.shop-add-lines.is-updating').length === 0, null);
    await waitForRequests(stub, 'POST', /^\/api\/shopping\/lists\/[^/]+\/preview$/, 2);
    assert.equal(previews(stub).at(-1).path, '/api/shopping/lists/groceries/preview', 'the default list by its id, once the lists are in');
    assert.equal(previews(stub).at(-1).body.recipes[0].if_present, 'again');
    assert.equal(await focused(page), 'present:again', 'the focus stays on the choice');
    await dlg(page).getByRole('button', { name: /^Add \d+ items$/ }).click();
    await dlg(page).waitFor({ state: 'detached' });
    assert.equal(commits(stub)[0].body.recipes[0].if_present, 'again');
    const lrs = stub.shopState().recipes.get('groceries').filter((r) => r.recipe_title === 'Garlic Pasta');
    assert.equal(lrs.length, 2);
  }).then(() => withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: { shopping: ON, shoppingSeed: { ...SAMPLE, offers: OFFERS } } }, async ({ page, stub }) => {
    await openDialog(page, stub);
    await dlg(page).getByRole('button', { name: /^Add \d+ items$/ }).click();
    await dlg(page).waitFor({ state: 'detached' });
    assert.equal(commits(stub)[0].body.recipes[0].if_present, 'raise');
    const lrs = stub.shopState().recipes.get('groceries').filter((r) => r.recipe_title === 'Garlic Pasta');
    assert.deepEqual(lrs.map((r) => r.servings), [12]);
  })));

test('preview_expired: the fresh preview with a notice, the choices kept where their lines still are', () =>
  withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: STUB, allowHttp: [409] }, async ({ page, stub }) => {
    await openDialog(page, stub);
    const d = dlg(page);
    await d.getByRole('checkbox', { name: '30 g parmesan optional' }).check();
    await item(page, 'r0-l2').getByRole('radio', { name: 'Keep apart' }).check();
    stub.shopExpirePreviews(1);
    await d.getByRole('button', { name: 'Add 8 items' }).click();
    const notice = d.locator('.banner', { hasText: 'The list changed meanwhile' });
    await notice.waitFor();
    assert.equal(commits(stub)[0].status, 409);
    assert.equal(await notice.evaluate((n) => n === document.activeElement), true, 'the notice takes the focus');
    assert.equal(await d.isVisible(), true);
    assert.equal(await d.getByRole('checkbox', { name: '30 g parmesan optional' }).isChecked(), true);
    assert.equal(await item(page, 'r0-l2').getByRole('radio', { name: 'Keep apart' }).isChecked(), true);
    await d.getByRole('button', { name: 'Add 8 items' }).click();
    await d.waitFor({ state: 'detached' });
    const second = commits(stub)[1];
    assert.equal(second.status, 200);
    assert.notEqual(second.body.preview_token, commits(stub)[0].body.preview_token, 'the fresh token');
    assert.deepEqual(second.body.include, ['r0-l7']);
    assert.deepEqual(second.body.answers, { 'q1': { use: 'apart' } });
  }));

test('servings: a quick run of changes asks for one preview after a pause, with a quiet busy state; Add waits for it', () =>
  withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    await openDialog(page, stub);
    const d = dlg(page);
    const n = previews(stub).length;
    // three quick clicks (in one go: the pause after a click is short)
    await d.getByRole('button', { name: 'More servings' }).evaluate((b) => { b.click(); b.click(); b.click(); });
    assert.equal(await d.locator('.shop-add-busy').isVisible(), true, 'Updating… shows at once');
    assert.equal(await d.locator('.shop-add-go').isDisabled(), true, 'Add waits');
    await page.waitForFunction(() => !document.querySelector('.shop-add-lines.is-updating'));
    assert.equal(previews(stub).length, n + 1, 'one preview for three clicks');
    assert.equal(previews(stub).at(-1).body.recipes[0].servings, 7);
    assert.equal(await item(page, 'r0-l1').locator('.shop-add-text').textContent(), '350 g spaghetti');
    assert.match(await d.locator('.shop-add-group-title').first().textContent(), /amounts for 7 servings \(×1.75\)/);
    assert.equal(await d.locator('.shop-add-busy').isVisible(), false);
    // typing as well
    await d.getByRole('spinbutton', { name: 'Servings' }).fill('12');
    await page.waitForFunction(() => document.querySelector('.shop-add-item[data-line-id="r0-l1"] .shop-add-text').textContent === '600 g spaghetti');
    assert.equal(previews(stub).length, n + 2);
    // nothing for an empty or 0
    await d.getByRole('spinbutton', { name: 'Servings' }).fill('0');
    await page.waitForTimeout(450);
    assert.equal(previews(stub).length, n + 2);
    assert.match(await d.locator('.shop-add-amount .field-error').textContent(), /above 0/);
  }));

test('servings start where the Scale sheet was left in this tab', () =>
  withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    await page.locator('.recipe-actions').waitFor();
    await page.evaluate((id) => sessionStorage.setItem('simmer-scale:' + id, JSON.stringify({ kind: 'servings', servings: 6 })), PASTA_ID);
    await openDialog(page, stub, null);
    assert.equal(await dlg(page).getByRole('spinbutton', { name: 'Servings' }).inputValue(), '6');
    assert.equal(previews(stub)[0].body.recipes[0].servings, 6);
    await page.keyboard.press('Escape');
    await page.evaluate((id) => sessionStorage.setItem('simmer-scale:' + id, JSON.stringify({ kind: 'factor', factor: 2 })), PASTA_ID);
    await openDialog(page, stub, null);
    assert.equal(await dlg(page).getByRole('spinbutton', { name: 'Servings' }).inputValue(), '8');
  }));

test('another list: the preview is asked for that list and the toast names it', () =>
  withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    await openDialog(page, stub);
    await dlg(page).getByRole('combobox', { name: 'Adds to' }).selectOption({ label: 'Costco run' });
    await waitForRequests(stub, 'POST', '/api/shopping/lists/costco/preview');
    await page.waitForFunction(() => !document.querySelector('.shop-add-lines.is-updating'));
    // nothing is on that list: no merges
    assert.equal(await dlg(page).locator('.shop-add-merge').count(), 0);
    await dlg(page).getByRole('button', { name: /^Add \d+ items$/ }).click();
    await page.locator('#toasts .toast', { hasText: 'Added to Costco run.' }).getByRole('button', { name: 'Show list' }).click();
    await page.getByRole('heading', { name: 'Costco run', level: 1 }).waitFor();
    assert.equal(await page.evaluate(() => location.hash), '#/shopping/costco');
  }));

test('skip staples switched off for this add: the staples are lines like the others', () =>
  withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    await openDialog(page, stub);
    await dlg(page).getByRole('switch', { name: 'Skip staples for this add' }).uncheck();
    await page.waitForFunction(() => document.querySelector('.shop-add-item[data-line-id="r0-l9"]'));
    assert.equal(previews(stub).at(-1).body.skip_staples, false);
    assert.equal(await dlg(page).getByRole('checkbox', { name: '1 tsp kosher salt staple' }).isChecked(), true);
    assert.match(await dlg(page).getByRole('region', { name: /Staples, left out/ }).textContent(), /added like everything else/);
    await dlg(page).getByRole('button', { name: /^Add \d+ items$/ }).click();
    await dlg(page).waitFor({ state: 'detached' });
    assert.equal(commits(stub)[0].body.skip_staples, false);
  }));

test('keyboard: Enter opens it on the servings, Space ticks, Escape closes and gives the focus back; a failing preview offers Try again', () =>
  withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: STUB, allowHttp: [500] }, async ({ page, stub }) => {
    const btn = page.getByRole('button', { name: 'Add to list' });
    await btn.waitFor();
    await btn.focus();
    await page.keyboard.press('Enter');
    await dlg(page).locator('.shop-add-items').waitFor();
    assert.equal(await focused(page), 'servings');
    await dlg(page).getByRole('checkbox', { name: '30 g parmesan optional' }).focus();
    await page.keyboard.press('Space');
    assert.equal(await dlg(page).getByRole('checkbox', { name: '30 g parmesan optional' }).isChecked(), true);
    assert.equal(await focused(page), 'line:r0-l7', 'the focus stays on the box after the redraw');
    await page.keyboard.press('Escape');
    await dlg(page).waitFor({ state: 'detached' });
    assert.equal(await focused(page), 'Add to list');
    assert.equal(commits(stub).length, 0, 'nothing written');
    // an error
    stub.override('POST', /^\/api\/shopping\/lists\/[^/]+\/preview$/, 500, { error: { code: 'internal', message: 'the database is gone' } });
    await page.keyboard.press('Enter');
    const err = dlg(page).locator('.shop-add-msg .banner');
    await err.waitFor();
    assert.match(await err.textContent(), /database is gone/);
    await err.getByRole('button', { name: 'Try again' }).click();
    await dlg(page).locator('.shop-add-items').waitFor();
    assert.equal(await dlg(page).locator('.shop-add-msg .banner').count(), 0);
  }));

test('on a phone the dialog is a bottom sheet with 44px targets and no sideways scrolling at 320px', () =>
  withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: STUB, viewport: { width: 390, height: 844 }, context: { hasTouch: true } }, async ({ page, stub }) => {
    await page.getByRole('button', { name: 'Add to list' }).tap();
    await dlg(page).locator('.shop-add-items').waitFor();
    assert.equal(await page.locator('dialog.sheet.sheet-bottom.shop-add-dialog').count(), 1);
    const tick = await item(page, 'r0-l1').locator('.shop-add-tick').boundingBox();
    assert.ok(tick.height >= 43.9, 'the tick target is ' + tick.height);
    await page.setViewportSize({ width: 320, height: 640 });
    await settle(page);
    assert.equal(await dlg(page).evaluate((d) => d.scrollWidth - d.clientWidth), 0, 'no sideways scrolling in the sheet');
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth), 0);
  }));

// ---- loading, and the quiet follow-up of a preview that says `suggesting` ---------------------------------

const PREVIEW_RE = /^\/api\/shopping\/lists\/[^/]+\/preview$/;
const listReads = (stub) => stub.log.filter((r) => r.method === 'GET' && r.path === '/api/shopping/lists' && !r.query.archived).length;
/** The page's own constants (views/shopping-add.js). */
const consts = (page) => page.evaluate(() => import('/assets/js/views/shopping-add.js').then((m) => ({ step: m.STEP_DELAY, follow: [...m.FOLLOW_DELAYS], typed: m.PREVIEW_DELAY })));
/** Wait until the page has an answer to the nth preview and has had a moment to show it. */
async function answered(page, stub, n) {
  await waitForRequests(stub, 'POST', PREVIEW_RE, n);
  await page.waitForFunction(() => !document.querySelector('.shop-add-lines.is-updating'));
  await page.waitForTimeout(150);
}

test('opening: the first preview goes to the default list at once, without waiting for the lists; no staples request', () =>
  withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    await page.locator('.recipe-actions').first().waitFor();
    // the lists answer only once the preview is out
    let held = 0;
    await page.route('**/api/shopping/lists', async (route) => {
      if (route.request().method() !== 'GET') return route.continue();
      held += 1;
      await waitForRequests(stub, 'POST', PREVIEW_RE);
      await new Promise((r) => setTimeout(r, 300));
      return route.continue();
    });
    const reads = stub.log.length;
    await page.getByRole('button', { name: 'Add to list' }).click();
    await dlg(page).locator('.shop-add-items').first().waitFor();
    assert.equal(previews(stub)[0].path, '/api/shopping/lists/default/preview');
    // the lines show while the picker still waits
    assert.equal(await dlg(page).getByRole('combobox', { name: 'Adds to' }).isDisabled(), true);
    await page.waitForFunction(() => document.querySelector('.shop-add-list select option:checked')?.textContent === 'Groceries (default)');
    assert.ok(held >= 1, 'the lists were read');
    await settle(page);
    assert.equal(previews(stub).length, 1, 'default is the default list: no second preview');
    assert.equal(stub.log.slice(reads).filter((r) => r.path === '/api/shopping/staples').length, 0, 'no staples request');
    // the next one names the list by its id, and Add commits to it
    await dlg(page).getByRole('button', { name: 'More servings' }).click();
    await answered(page, stub, 2);
    assert.equal(previews(stub)[1].path, '/api/shopping/lists/groceries/preview');
  }));

test('opening: a failing list read shows its error, and the preview of the default list is still shown', () =>
  withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: STUB, allowHttp: [500] }, async ({ page, stub }) => {
    await page.locator('.recipe-actions').first().waitFor();
    stub.override('GET', '/api/shopping/lists', 500, { error: { code: 'internal', message: 'the lists are away' } });
    await page.getByRole('button', { name: 'Add to list' }).click();
    await dlg(page).locator('.shop-add-msg .banner', { hasText: 'the lists are away' }).waitFor();
    await dlg(page).locator('.shop-add-items').first().waitFor();
    assert.equal(await dlg(page).getByRole('combobox', { name: 'Adds to' }).isDisabled(), true);
    assert.equal(await dlg(page).getByRole('button', { name: /^Add \d+ items$/ }).isDisabled(), false);
  }));

test('"Skip staples" starts at the household setting the preview brings', () =>
  withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: { shopping: ON, shoppingSeed: { ...ADD_SAMPLE, skip_staples: false } } }, async ({ page, stub }) => {
    await openDialog(page, stub);
    assert.equal(await dlg(page).getByRole('switch', { name: 'Skip staples for this add' }).isChecked(), false);
    assert.equal(await dlg(page).getByRole('checkbox', { name: '1 tsp kosher salt staple' }).isChecked(), true);
    assert.equal(previews(stub)[0].body.skip_staples, undefined, 'nothing sent until changed');
  }).then(() => withPage({ hash: '#/', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    // skipping, though this recipe has no staple to skip: the switch says the setting
    addSauceRecipes(stub);
    await page.evaluate(() => { location.hash = '#/r/pizza'; });
    await page.getByRole('heading', { name: 'Pizza night', level: 1 }).waitFor();
    await openDialog(page, stub, null);
    assert.equal(await dlg(page).getByRole('switch', { name: 'Skip staples for this add' }).isChecked(), true);
    assert.match(await dlg(page).getByRole('region', { name: /Staples, left out/ }).textContent(), /None of the staples is in this recipe/);
  })));

test('the stepper asks after a shorter pause than typing; a preview does not read the lists again for the cart count', () =>
  withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    await openDialog(page, stub);
    const c = await consts(page);
    assert.ok(c.step < c.typed, `${c.step} < ${c.typed}`);
    await page.waitForTimeout(800);
    const reads = listReads(stub);
    await dlg(page).getByRole('button', { name: 'More servings' }).click();
    await answered(page, stub, 2);
    await page.waitForTimeout(700);
    assert.equal(listReads(stub), reads, 'no GET /api/shopping/lists after a preview');
  }));

// onions ask without a suggestion until the AI answers; chicken thighs ask with one (r0-l10, q2);
// parmesan has no aisle yet
const ASKING = { 'garlic-pasta': [...OFFERS['garlic-pasta'].map((o) => (o.name === 'onions' ? { ...o, suggestion: undefined, ask: true } : o)),
  { name: 'chicken thighs', amount: 2, unit: 'lb', suggestion: { text: '1.7 kg chicken thighs', source: 'known' } }] };

test('suggesting: asked again quietly; an aisle and a suggestion arrive, Add stays usable, the focus and the visitor\'s answer stay', () =>
  withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: STUB, clock: true }, async ({ page, stub }) => {
    stub.seedShopping({ offers: ASKING });
    stub.shopSuggesting(1, { aisles: { parmesan: 'Dairy & eggs' }, suggestions: { onion: '3 onions' } });
    await openDialog(page, stub);
    const d = dlg(page);
    const c = await consts(page);
    assert.deepEqual(c.follow, [2500, 4000, 6000, 8000]);
    assert.equal(await item(page, 'r0-l7').locator('.shop-add-aisle').textContent(), 'Other');
    const onionsQ = item(page, 'r0-l2').getByRole('group', { name: /Combine/ });
    assert.equal(await onionsQ.getByRole('radio', { name: 'Keep apart' }).isChecked(), true, 'no suggestion yet');
    // the visitor answers the chicken question and leaves the focus on a box
    const chickenQ = item(page, 'r0-l10').getByRole('group', { name: /Combine/ });
    await chickenQ.getByRole('radio', { name: 'Keep apart' }).check();
    await d.getByRole('checkbox', { name: '30 g parmesan optional' }).check();
    assert.equal(await focused(page), 'line:r0-l7');
    // the follow-up is held on its way: nothing looks busy meanwhile
    let release, out = false;
    const gate = new Promise((r) => { release = r; });
    await page.route('**/api/shopping/lists/*/preview', async (route) => { out = true; await gate; await route.continue(); });
    await page.clock.runFor(c.follow[0]);
    for (let i = 0; i < 100 && !out; i += 1) await page.waitForTimeout(20);
    assert.ok(out, 'the follow-up is on its way');
    await page.waitForTimeout(100);
    assert.equal(await d.locator('.shop-add-busy').isVisible(), false, 'no "Updating…"');
    assert.equal(await d.locator('.shop-add-lines.is-updating').count(), 0, 'the lines are not dimmed');
    assert.equal(await d.locator('.shop-add-go').isDisabled(), false, 'Add stays usable');
    release();
    await waitForRequests(stub, 'POST', PREVIEW_RE, 2);
    await page.waitForFunction(() => document.querySelector('.shop-add-item[data-line-id="r0-l7"] .shop-add-aisle')?.textContent === 'Dairy & eggs, AI guess');
    assert.equal(previews(stub)[1].body.recipes[0].servings, 4, 'the same request');
    // the untouched answer follows the new suggestion; the visitor's own stays
    assert.equal(await onionsQ.getByRole('radio', { name: 'Use “3 onions” suggested by AI' }).isChecked(), true);
    assert.equal(await chickenQ.getByRole('radio', { name: 'Keep apart' }).isChecked(), true);
    assert.equal(await d.getByRole('checkbox', { name: '30 g parmesan optional' }).isChecked(), true);
    assert.equal(await focused(page), 'line:r0-l7', 'the focus stays');
    assert.equal(await d.locator('.shop-add-busy').isVisible(), false);
    // it says no more: nothing else is asked
    await page.clock.runFor(30_000);
    await settle(page);
    assert.equal(previews(stub).length, 2);
    await d.getByRole('button', { name: /^Add \d+ items$/ }).click();
    await d.waitFor({ state: 'detached' });
    assert.deepEqual(commits(stub)[0].body.answers, { q1: { use: 'suggestion' }, q2: { use: 'apart' } });
  }));

test('suggesting: at most four follow-ups in a row, with growing pauses', () =>
  withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: STUB, clock: true }, async ({ page, stub }) => {
    stub.shopSuggesting(100);
    await openDialog(page, stub);
    const c = await consts(page);
    await page.waitForTimeout(150);
    for (let i = 0; i < c.follow.length; i += 1) {
      // not before its pause
      await page.clock.runFor(c.follow[i] - 1000);
      await page.waitForTimeout(50);
      assert.equal(previews(stub).length, i + 1, `follow-up ${i + 1} waits ${c.follow[i]} ms`);
      await page.clock.runFor(1000);
      await answered(page, stub, i + 2);
    }
    await page.clock.runFor(60_000);
    await settle(page);
    assert.equal(previews(stub).length, 1 + c.follow.length);
  }));

test('suggesting: a servings change, closing or a text box with the focus stop or hold the follow-up', () =>
  withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: STUB, clock: true }, async ({ page, stub }) => {
    // a change before the pause: its own answer says no more, so nothing follows
    stub.shopSuggesting(1);
    await openDialog(page, stub);
    await dlg(page).getByRole('button', { name: 'More servings' }).click();
    await answered(page, stub, 2);
    await page.clock.runFor(30_000);
    await settle(page);
    assert.equal(previews(stub).length, 2, 'the waiting follow-up went with the change');
    // closing
    await page.keyboard.press('Escape');
    await dlg(page).waitFor({ state: 'detached' });
    stub.shopSuggesting(100);
    await openDialog(page, stub, null);
    const n = previews(stub).length;
    await page.keyboard.press('Escape');
    await dlg(page).waitFor({ state: 'detached' });
    await page.clock.runFor(30_000);
    await settle(page);
    assert.equal(previews(stub).length, n, 'nothing after closing');
    // typing in an answer: the follow-up waits, the text and the caret stay
    stub.shopSuggesting(1, { suggestions: { onion: '2 big onions' } });
    await openDialog(page, stub, null);
    const m = previews(stub).length;
    const q = item(page, 'r0-l2').getByRole('group', { name: /Combine/ });
    await q.getByRole('radio', { name: 'Type it:' }).check();
    const box = q.getByRole('textbox', { name: 'What to buy of onions' });
    await box.fill('4 on');
    await page.clock.runFor(10_000);
    await settle(page);
    assert.equal(previews(stub).length, m, 'held while the box has the focus');
    assert.equal(await box.inputValue(), '4 on');
    assert.equal(await focused(page), 'qtext:q1');
    await page.keyboard.type('ions');
    await dlg(page).getByRole('checkbox', { name: '30 g parmesan optional' }).focus();
    await page.clock.runFor(1500);
    await answered(page, stub, m + 1);
    assert.equal(await box.inputValue(), '4 onions', 'the typed answer stays');
    assert.equal(await q.getByRole('radio', { name: 'Type it:' }).isChecked(), true);
  }));

// ---- on the list page --------------------------------------------------------------------------------------

const LIST = { shopping: ON, shoppingSeed: SAMPLE };
const recipeRow = (page, id) => page.locator(`.shop-recipe[data-list-recipe-id="${id}"]`);
const lit = (page) => page.locator('.shop-line.is-highlighted').evaluateAll((xs) => xs.map((x) => x.dataset.itemId));
async function ready(page, title = 'Groceries') { await page.getByRole('heading', { name: title, level: 1 }).waitFor(); }

test('a recipe\'s lines light up while it is hovered, focused or its menu is open', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: LIST }, async ({ page }) => {
    await ready(page);
    assert.deepEqual(await lit(page), []);
    await recipeRow(page, 'lr-pasta').locator('> .shop-recipe-head').hover();
    assert.deepEqual(await lit(page), ['onions', 'garlic', 'cream']);
    await page.mouse.move(5, 5);
    assert.deepEqual(await lit(page), []);
    const more = page.getByRole('button', { name: 'Actions for Garlic Pasta' });
    await more.focus();
    assert.deepEqual(await lit(page), ['onions', 'garlic', 'cream']);
    await more.press('Enter');
    const m = page.getByRole('menu', { name: 'Garlic Pasta' });
    await m.waitFor();
    await page.mouse.move(5, 5);
    assert.deepEqual(await lit(page), ['onions', 'garlic', 'cream'], 'still marked while the menu is open');
    assert.deepEqual(await m.getByRole('menuitem').allTextContents(), ['Change servings…', 'Open recipe', 'Remove from the list…']);
    assert.equal(await m.getByRole('menuitem', { name: 'Open recipe' }).getAttribute('href'), '#/r/garlic-pasta');
    await page.keyboard.press('Escape');
    // a recipe no longer in the collection: no Open, no Refresh
    await page.getByRole('button', { name: 'Actions for Old Stew' }).click();
    assert.deepEqual(await page.getByRole('menu', { name: 'Old Stew' }).getByRole('menuitem').allTextContents(), ['Change servings…', 'Remove from the list…']);
    await page.keyboard.press('Escape');
  }));

test('change servings: a small sheet with a stepper; every line it has a share in follows; the list\'s revision is sent', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: LIST }, async ({ page, stub }) => {
    await ready(page);
    await page.getByRole('button', { name: 'Actions for Garlic Pasta' }).click();
    await page.getByRole('menuitem', { name: 'Change servings…' }).click();
    const sh = page.getByRole('dialog', { name: 'Servings of “Garlic Pasta”' });
    await sh.waitFor();
    const inp = sh.getByRole('spinbutton', { name: 'Servings' });
    assert.equal(await inp.inputValue(), '8');
    assert.equal(await focused(page), 'servings');
    await sh.getByRole('button', { name: 'More servings' }).click();
    await sh.getByRole('button', { name: 'Save' }).click();
    await sh.waitFor({ state: 'detached' });
    const req = (await waitForRequests(stub, 'PATCH', '/api/shopping/lists/groceries/recipes/lr-pasta'))[0];
    assert.deepEqual(req.body, { servings: 9, expected_revision: 1 });
    await page.locator('#toasts .toast', { hasText: 'Garlic Pasta: now 9 servings.' }).waitFor();
    assert.match(await recipeRow(page, 'lr-pasta').textContent(), /9 servings/);
    // its share of the merged onions and of the cream follows (2 at 8 servings -> 2.25 at 9)
    assert.equal(await page.locator('.shop-line[data-item-id="onions"] .shop-amount').textContent(), '2.25 + 1 cup chopped');
    assert.equal(await page.locator('.shop-line[data-item-id="cream"] .shop-amount').textContent(), '1.13 cups');
    // a line changed by hand keeps its text
    assert.equal(await page.locator('.shop-line[data-item-id="garlic"] .shop-text').textContent(), '1 head garlic');
    assert.equal(await focused(page), 'recipe:lr-pasta', 'the focus is back on its menu button');
  }));

test('change servings of a recipe with a sub-recipe asks first; a stale list is read again', () =>
  withPage({ hash: '#/shopping', login: 'alice', allowHttp: [409], stub: { shopping: ON, shoppingSeed: { ...SAMPLE, lists: [{ ...SAMPLE.lists[0],
    recipes: [...SAMPLE.lists[0].recipes, { id: 'lr-bread', recipe_id: 'bread', recipe_title: 'Bread', servings: 2, base_servings: 2, scale_factor: 1, parent_id: 'lr-pasta', item_ids: ['towels'] }] }] } } }, async ({ page, stub }) => {
    await ready(page);
    // nested under its parent, with no menu of its own
    const subs = recipeRow(page, 'lr-pasta').getByRole('list', { name: 'Added with Garlic Pasta' });
    await subs.getByRole('link', { name: 'Bread' }).waitFor();
    assert.equal(await page.getByRole('button', { name: 'Actions for Bread' }).count(), 0);
    assert.match(await recipeRow(page, 'lr-pasta').locator('> .shop-recipe-head').textContent(), /4 lines/);
    await page.getByRole('button', { name: 'Actions for Garlic Pasta' }).click();
    await page.getByRole('menuitem', { name: 'Change servings…' }).click();
    const sh = page.getByRole('dialog', { name: 'Servings of “Garlic Pasta”' });
    assert.match(await sh.textContent(), /Bread came with it and changes by the same amount/);
    await sh.getByRole('spinbutton', { name: 'Servings' }).fill('4');
    await sh.getByRole('button', { name: 'Save' }).click();
    const ask = page.getByRole('dialog', { name: 'Change Bread too?' });
    await ask.getByRole('button', { name: 'Cancel' }).click();
    assert.equal(await sh.isVisible(), true, 'the sheet stays');
    assert.equal(stub.log.filter((r) => r.method === 'PATCH').length, 0);
    // someone else changed the list meanwhile: 409, the list is read again
    stub.shopEdit('groceries', (s, list) => { list.revision = 5; });
    await sh.getByRole('button', { name: 'Save' }).click();
    await ask.getByRole('button', { name: 'Change both' }).click();
    await page.locator('#toasts .toast', { hasText: 'This list was changed somewhere else' }).waitFor();
    assert.equal(stub.log.find((r) => r.method === 'PATCH').status, 409);
    await sh.waitFor({ state: 'detached' });
    // again with the new revision
    await page.getByRole('button', { name: 'Actions for Garlic Pasta' }).click();
    await page.getByRole('menuitem', { name: 'Change servings…' }).click();
    await sh.getByRole('spinbutton', { name: 'Servings' }).fill('4');
    await sh.getByRole('button', { name: 'Save' }).click();
    await ask.getByRole('button', { name: 'Change both' }).click();
    await sh.waitFor({ state: 'detached' });
    const ok = stub.log.filter((r) => r.method === 'PATCH').at(-1);
    assert.equal(ok.status, 200);
    assert.equal(ok.body.expected_revision, 5);
    assert.match(await subs.textContent(), /1 serving/);
  }));

test('remove a recipe: asked first, saying what goes and what stays; its share comes off shared lines', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: LIST }, async ({ page, stub }) => {
    await ready(page);
    await page.getByRole('button', { name: 'Actions for Garlic Pasta' }).click();
    await page.getByRole('menuitem', { name: 'Remove from the list…' }).click();
    const ask = page.getByRole('dialog', { name: 'Remove “Garlic Pasta” from the list?' });
    assert.equal(await ask.locator('p').textContent(),
      '1 line of its own goes. Its share comes off 1 line it shares with other recipes (onions). 1 line you ticked or changed by hand stays.');
    assert.equal(await focused(page), 'Cancel', 'Cancel has the focus (a danger)');
    await ask.getByRole('button', { name: 'Remove' }).click();
    const req = (await waitForRequests(stub, 'DELETE', '/api/shopping/lists/groceries/recipes/lr-pasta'))[0];
    assert.equal(req.query.expected_revision, '1');
    await page.locator('#toasts .toast', { hasText: '“Garlic Pasta” is off the list.' }).waitFor();
    assert.equal(await recipeRow(page, 'lr-pasta').count(), 0);
    assert.equal(await page.locator('.shop-line[data-item-id="cream"]').count(), 0);
    assert.equal(await page.locator('.shop-line[data-item-id="onions"] .shop-amount').textContent(), '1 cup chopped');
    assert.equal(await page.locator('.shop-line[data-item-id="garlic"] .shop-text').textContent(), '1 head garlic', 'changed by hand: stays');
    assert.deepEqual(await lit(page), []);
  }));

test('refresh from the recipe: offered (and marked) only when the recipe changed since it was added', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: { shopping: ON, shoppingSeed: { ...SAMPLE, offers: { 'garlic-pasta': [{ name: 'heavy cream', amount: 1, unit: 'cup' }, { name: 'basil', amount: 1, unit: 'bunch' }] },
    lists: [{ ...SAMPLE.lists[0], recipes: SAMPLE.lists[0].recipes.map((r) => (r.id === 'lr-pasta' ? { ...r, recipe_changed: true } : r)) }] } } }, async ({ page, stub }) => {
    await ready(page);
    assert.equal(await recipeRow(page, 'lr-pasta').locator('.shop-recipe-changed').textContent(), 'changed since it was added');
    await page.getByRole('button', { name: 'Actions for Garlic Pasta' }).click();
    await page.getByRole('menuitem', { name: 'Refresh from the recipe' }).click();
    const req = (await waitForRequests(stub, 'POST', '/api/shopping/lists/groceries/recipes/lr-pasta/refresh'))[0];
    assert.deepEqual(req.body, { expected_revision: 1 });
    await page.locator('#toasts .toast', { hasText: '“Garlic Pasta” is up to date with the recipe.' }).waitFor();
    assert.equal(await recipeRow(page, 'lr-pasta').locator('.shop-recipe-changed').count(), 0);
    await page.locator('.shop-line', { hasText: 'basil' }).waitFor();
    assert.equal(await page.locator('.shop-line', { hasText: 'heavy cream' }).locator('.shop-amount').textContent(), '2 cups', 'at the same 8 servings');
    await page.getByRole('button', { name: 'Actions for Garlic Pasta' }).click();
    assert.equal(await page.getByRole('menuitem', { name: 'Refresh from the recipe' }).count(), 0);
    await page.keyboard.press('Escape');
  }));

test('read only: no recipe menu; hovering still marks the lines', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: { ...LIST, access: { levels: { shopping_write: 'admin' } } } }, async ({ page }) => {
    await ready(page);
    assert.equal(await page.locator('.shop-recipe-more').count(), 0);
    await recipeRow(page, 'lr-stew').locator('> .shop-recipe-head').hover();
    assert.deepEqual(await lit(page), ['onions', 'broth']);
  }));

test('on a phone the recipe menu is a bottom sheet and the servings sheet fits 320px', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: LIST, viewport: { width: 320, height: 640 }, context: { hasTouch: true } }, async ({ page }) => {
    await ready(page);
    const more = page.getByRole('button', { name: 'Actions for Garlic Pasta' });
    const box = await more.boundingBox();
    assert.ok(box.width >= 44 && box.height >= 44);
    await more.tap();
    await page.getByRole('menuitem', { name: 'Change servings…' }).tap();
    const sh = page.getByRole('dialog', { name: 'Servings of “Garlic Pasta”' });
    await sh.waitFor();
    assert.equal(await sh.evaluate((d) => d.scrollWidth - d.clientWidth), 0);
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth), 0);
  }));

// ---- aisle for each food -----------------------------------------------------------------------------------------

const FOODS = { shopping: ON, shoppingSeed: { ...SAMPLE, foods: [
  { name: 'chicken broth', aisle: 'Soups & canned', source: 'rule' },
  { name: 'chicken thighs', aisle: 'Meat & seafood', source: 'rule' },
  { name: 'tahini', aisle: 'International', source: 'ai' },
  { name: 'liquid smoke', aisle: 'Condiments & oils', source: 'user' },
  { name: 'diastatic malt powder', aisle: 'Baking', source: 'rule' },
] } };

test('aisle for each food: searchable, the source of each guess shown, a new aisle saved with the food', () =>
  withPage({ hash: '#/shopping/foods', login: 'alice', stub: FOODS }, async ({ page, stub }) => {
    const card = page.getByRole('region', { name: 'Aisle for each food' });
    await card.locator('.food').first().waitFor();
    const names = await card.locator('.food-name').allTextContents();
    assert.deepEqual(names.slice(0, 3), ['chicken broth rule', 'chicken thighs rule', 'diastatic malt powder rule']);
    const tahini = card.locator('.food[data-food="tahini"]');
    assert.equal(await tahini.locator('.food-source').textContent(), 'AI guess');
    assert.equal(await card.locator('.food[data-food="liquid smoke"] .food-source').textContent(), 'set by hand');
    // search
    await card.getByRole('searchbox', { name: 'Find a food' }).fill('tah');
    assert.equal(await card.locator('.food').count(), 1);
    assert.equal(await card.locator('.food-count').textContent(), '1 food found');
    // change the aisle
    const sel = card.getByRole('combobox', { name: 'Aisle for tahini' });
    assert.equal(await sel.inputValue(), 'International');
    await sel.focus();
    await sel.selectOption('Condiments & oils');
    const req = (await waitForRequests(stub, 'PUT', '/api/shopping/foods/tahini/aisle'))[0];
    assert.deepEqual(req.body, { aisle: 'Condiments & oils' });
    await page.waitForFunction(() => document.querySelector('.food[data-food="tahini"] .food-source').textContent === 'set by hand');
    assert.equal(await focused(page), 'food:tahini', 'the focus stays on the picker');
    assert.equal(stub.shopState().foodAisles.get('tahini'), 'Condiments & oils');
    // the search stays across a visit to another section
    const menu = page.getByRole('navigation', { name: 'Sections of staples and aisles' });
    await menu.getByRole('link', { name: 'Staples' }).click();
    await page.getByRole('textbox', { name: 'Add a staple' }).waitFor();
    await menu.getByRole('link', { name: 'Food aisles' }).click();
    assert.equal(await card.getByRole('searchbox', { name: 'Find a food' }).inputValue(), 'tah');
    assert.equal(await card.locator('.food').count(), 1);
  }));

test('aisle for each food, read only: the aisles as text, no picker', () =>
  withPage({ hash: '#/shopping/foods', login: 'alice', stub: { ...FOODS, access: { levels: { shopping_write: 'admin' } } } }, async ({ page }) => {
    const card = page.getByRole('region', { name: 'Aisle for each food' });
    await card.locator('.food').first().waitFor();
    assert.equal(await card.getByRole('combobox').count(), 0);
    assert.equal(await card.locator('.food[data-food="tahini"] .food-aisle-text').textContent(), 'International');
  }));
