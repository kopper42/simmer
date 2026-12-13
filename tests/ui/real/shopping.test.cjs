'use strict';
// Shopping lists against the REAL server (examples/ui_server.rs started with `--shopping`): the
// pages of views/shopping-*.js and "Add to list" on a recipe, with the real router, the real
// service and the dev Postgres. What the pages send and what the server answers are both real;
// nothing is faked. The test repository has Garlic Pasta (servings 4: olive oil and salt are
// staples, garlic, spaghetti) and Bread (servings 2); a test pushes more recipes as an outside
// edit (/__test/external) and syncs.
const { test, after } = require('node:test');
const { withRealPage, closeBrowser, available, assert } = require('../lib/real-server.cjs');
after(closeBrowser);

const skip = available() ? false : 'dev/cargo.sh not found (set RECIPE_CARGO)';
const SHOP = { serverArgs: ['--shopping'], timeout: 20000 };

const esc = (t) => t.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
const csrfOf = async (page) => (await (await page.request.get('/api/me')).json()).csrf;
/** A call of the API with the page's session. */
async function call(page, method, path, data) {
  const r = await page.request.fetch(path, { method, headers: { 'x-csrf-token': await csrfOf(page), 'content-type': 'application/json' }, data: data === undefined ? undefined : data });
  return { status: r.status(), body: await r.json().catch(() => null) };
}
const detail = async (page) => (await call(page, 'GET', '/api/shopping/lists/default')).body;
const texts = async (page) => (await detail(page)).items.filter((i) => !i.checked).map((i) => i.display_text).sort();
/** A line of the list by its whole text. */
const line = (page, text) => page.locator('.shop-line', { has: page.locator('.shop-text', { hasText: new RegExp(`^${esc(text)}$`) }) });
const group = (page, name) => page.locator('.shop-group').filter({ has: page.locator('.shop-group-title > span:first-child', { hasText: new RegExp(`^${esc(name)}$`) }) });
const toast = (page, text) => page.locator('#toasts .toast', { hasText: text });
const dlg = (page) => page.getByRole('dialog', { name: 'Add to shopping list' });

async function openList(page) {
  await page.evaluate(() => { location.hash = '#/shopping'; });
  await page.getByRole('heading', { name: 'Groceries', level: 1 }).waitFor();
}
async function addText(page, text) {
  const inp = page.getByRole('textbox', { name: 'Add an item' });
  await inp.fill(text);
  await inp.press('Enter');
  await page.waitForFunction(() => document.querySelector('input[data-fkey="add"]')?.value === '');
}
/** Open a recipe and its "Add to list" dialog; wait for the preview. */
async function openAdd(page, slug) {
  await page.evaluate((s) => { location.hash = '#/r/' + s; }, slug);
  await page.locator('.recipe-actions').first().waitFor();
  await page.getByRole('button', { name: 'Add to list' }).click();
  await dlg(page).locator('.shop-add-items').first().waitFor();
  await page.waitForFunction(() => !document.querySelector('.shop-add-lines.is-updating') && !document.querySelector('.shop-add-busy:not([hidden])'));
}
/** Push a recipe file as someone else would, and let the server read it. */
async function pushRecipe(page, server, path, content) {
  await server.post('/__test/external', { path, content, message: 'add ' + path });
  const r = await call(page, 'POST', '/api/sync', {});
  assert.ok(r.status < 300, JSON.stringify(r));
}
/** Record the shopping writes the page sends. */
function recordWrites(page) {
  const out = [];
  page.on('response', async (resp) => {
    const req = resp.request();
    const u = new URL(req.url());
    if (req.method() === 'GET' || !u.pathname.startsWith('/api/shopping/')) return;
    let body = null, response = null;
    try { body = JSON.parse(req.postData() || 'null'); } catch {}
    try { response = await resp.json(); } catch {}
    out.push({ method: req.method(), path: u.pathname + u.search, headers: req.headers(), body, status: resp.status(), response });
  });
  return out;
}
/** Wait until a recorded write matches (the response handler runs after the page has moved on). */
async function waitWrite(writes, pred, from = 0) {
  for (let i = 0; i < 100; i++) {
    const w = writes.slice(from).filter(pred).pop();
    if (w) return w;
    await new Promise((r) => setTimeout(r, 50));
  }
  throw new Error('no such write: ' + JSON.stringify(writes.map((w) => w.method + ' ' + w.path)));
}
/** Wait until the server's default list says what `f` expects. */
async function until(page, f) {
  let last;
  for (let i = 0; i < 100; i++) {
    last = await detail(page);
    if (f(last)) return last;
    await new Promise((r) => setTimeout(r, 50));
  }
  throw new Error('the list never got there: ' + JSON.stringify(last.items.map((i) => [i.display_text, i.checked])));
}

test('the list: the entry, the default list, free text that merges, tick, untick, clear, a change by hand and back, delete and undo', { skip }, () =>
  withRealPage(SHOP, async ({ page }) => {
    const writes = recordWrites(page);
    // the entry in the bar leads to the default list, made on first use
    await page.locator('.topbar .shop-link').click();
    await page.getByRole('heading', { name: 'Groceries', level: 1 }).waitFor();
    await page.getByRole('heading', { name: 'Nothing to buy yet' }).waitFor();
    // "2 lemons" twice is one line of 4
    await addText(page, '2 lemons');
    await line(page, '2 lemons').waitFor();
    await addText(page, '2 lemons');
    await line(page, '4 lemons').waitFor();
    assert.equal(await page.locator('.shop-line').count(), 1);
    assert.equal(await group(page, 'Produce').locator('.shop-line').count(), 1, 'by the rules, in Produce');
    await addText(page, 'paper towels');
    await group(page, 'Household').locator('.shop-line', { hasText: 'paper towels' }).waitFor();
    assert.deepEqual(await texts(page), ['4 lemons', 'paper towels']);
    assert.ok(writes.every((w) => w.headers['idempotency-key']), 'every write has an Idempotency-Key');
    // tick, the toast's undo, tick again, untick from the cart
    await page.getByRole('checkbox', { name: '4 lemons' }).check();
    await page.locator('.shop-cart .shop-line', { hasText: '4 lemons' }).waitFor();
    await toast(page, 'Ticked “4 lemons”.').getByRole('button', { name: 'Undo' }).click();
    await page.locator('.shop-main .shop-group .shop-line', { hasText: '4 lemons' }).waitFor();
    await page.waitForFunction(() => !document.querySelector('.shop-cart'));
    await until(page, (d) => d.items.find((i) => i.food_key === 'lemon').checked === false);
    await page.getByRole('checkbox', { name: '4 lemons' }).check();
    await page.locator('.shop-cart .shop-line', { hasText: '4 lemons' }).waitFor();
    await until(page, (d) => d.items.find((i) => i.food_key === 'lemon').checked === true);
    await page.locator('.shop-cart').getByRole('checkbox', { name: '4 lemons' }).click(); // the line leaves the cart at once
    await page.locator('.shop-group .shop-line', { hasText: '4 lemons' }).waitFor();
    await until(page, (d) => d.items.find((i) => i.food_key === 'lemon').checked === false);
    // clear the cart
    await page.getByRole('checkbox', { name: 'paper towels' }).check();
    await page.locator('.shop-cart .shop-line', { hasText: 'paper towels' }).waitFor();
    await page.locator('.shop-cart').getByRole('button', { name: 'Clear' }).click();
    await page.getByRole('dialog', { name: 'Clear the cart?' }).getByRole('button', { name: 'Clear' }).click();
    await toast(page, 'The cart is cleared (1 line).').waitFor();
    assert.deepEqual((await detail(page)).items.map((i) => i.display_text), ['4 lemons']);
    // a change by hand, and back to the calculated amount
    await page.getByRole('button', { name: 'Change 4 lemons' }).click();
    const sheet = page.getByRole('dialog', { name: 'Change “4 lemons”' });
    await sheet.getByRole('textbox', { name: 'Amount' }).fill('6');
    await sheet.getByRole('button', { name: 'Save' }).click();
    await toast(page, 'The line is changed.').waitFor();
    await line(page, '6 lemons').waitFor();
    assert.equal(await line(page, '6 lemons').locator('.shop-override').textContent(), 'Changed by hand, calculated amount: 4 lemons. Use the calculated amount');
    let it = (await detail(page)).items[0];
    assert.equal(it.override_text, '6 lemons');
    await line(page, '6 lemons').getByRole('button', { name: 'Use the calculated amount' }).click();
    await line(page, '4 lemons').waitFor();
    assert.equal((await detail(page)).items[0].override_text, null);
    // delete, and undo: the same line comes back
    it = (await detail(page)).items[0];
    await page.getByRole('button', { name: 'Change 4 lemons' }).click();
    await page.getByRole('dialog', { name: 'Change “4 lemons”' }).getByRole('button', { name: 'Delete' }).click();
    await toast(page, 'Deleted “4 lemons”.').getByRole('button', { name: 'Undo' }).click();
    await toast(page, '“4 lemons” is back on the list.').waitFor();
    await line(page, '4 lemons').waitFor();
    const back = (await detail(page)).items;
    assert.deepEqual(back.map((i) => [i.id, i.display_text]), [[it.id, '4 lemons']]);
    const restore = await waitWrite(writes, (w) => w.path.endsWith('/restore'));
    assert.equal(restore.status, 200);
    assert.equal(restore.response.item.id, it.id);
  }));

test('staples and aisles: a staple running low goes on the default list; aisles reordered; a food moved; the store renamed', { skip }, () =>
  withRealPage({ ...SHOP, hash: '#/shopping/staples' }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Staples and aisles', level: 1 }).waitFor();
    // a staple, running low
    const add = page.getByRole('textbox', { name: 'Add a staple' });
    await add.fill('saffron');
    await add.press('Enter');
    await toast(page, '“saffron” is a staple now.').waitFor();
    await page.getByRole('button', { name: 'saffron is running low' }).click();
    await page.waitForFunction(() => document.querySelector('[data-fkey="low:saffron"]')?.getAttribute('aria-pressed') === 'true');
    const st = (await call(page, 'GET', '/api/shopping/staples')).body;
    assert.deepEqual(st.staples.find((x) => x.food_key === 'saffron'), { food_key: 'saffron', name: 'saffron', synonyms: [], running_low: true });
    // reorder: Bakery to the top, with the keyboard
    await page.getByRole('navigation', { name: 'Sections of staples and aisles' }).getByRole('link', { name: 'Aisle order' }).click();
    const card = page.getByRole('region', { name: 'Aisle order' });
    await card.getByRole('button', { name: 'Move Bakery', exact: true }).focus();
    await page.keyboard.press('ArrowUp');
    await page.waitForFunction(() => document.querySelector('.aisle-list .aisle .aisle-name')?.textContent.startsWith('Bakery'));
    await page.waitForFunction(async () => (await (await fetch('/api/shopping/aisles')).json()).aisles[0].name === 'Bakery');
    // the next add to the default list brings the staple running low
    await openList(page);
    await addText(page, '2 lemons');
    await line(page, 'saffron').waitFor();
    assert.deepEqual(await texts(page), ['2 lemons', 'saffron']);
    assert.deepEqual(await page.locator('.shop-group-title > span:first-child').allTextContents(), ['Produce', 'Spices']);
    // aisle for each food: lemons to Snacks, for this list and later ones
    await page.evaluate(() => { location.hash = '#/shopping/foods'; });
    const foods = page.getByRole('region', { name: 'Aisle for each food' });
    const pick = foods.getByRole('combobox', { name: 'Aisle for lemons' });
    assert.equal(await pick.inputValue(), 'Produce');
    assert.equal(await foods.locator('.food[data-food="lemon"] .food-source').textContent(), 'rule');
    await pick.selectOption('Snacks');
    await page.waitForFunction(() => document.querySelector('.food[data-food="lemon"] .food-source')?.textContent === 'set by hand');
    assert.deepEqual((await call(page, 'GET', '/api/shopping/foods')).body.foods.find((f) => f.food_key === 'lemon'), { food_key: 'lemon', name: 'lemons', aisle: 'Snacks', source: 'user' });
    // the store: renamed; with one store there is no Remove
    await page.evaluate(() => { location.hash = '#/shopping/aisles'; });
    await card.getByRole('button', { name: 'Rename store My store' }).click();
    const d = page.getByRole('dialog', { name: 'Rename “My store”' });
    await d.getByRole('textbox', { name: 'Name' }).fill('Corner shop');
    await d.getByRole('button', { name: 'Rename' }).click();
    await toast(page, 'The store is now called “Corner shop”.').waitFor();
    assert.equal((await call(page, 'GET', '/api/shopping/aisles')).body.stores[0].name, 'Corner shop');
    assert.equal(await card.getByRole('button', { name: /^Remove store/ }).count(), 0);
    await openList(page);
    await group(page, 'Snacks').locator('.shop-line', { hasText: '2 lemons' }).waitFor();
  }));

test('"Add to list" from a recipe: the preview, a staple added back, a merge, the commit; a raise; rescale; refresh after the file changed; remove', { skip }, () =>
  withRealPage(SHOP, async ({ page, server }) => {
    const writes = recordWrites(page);
    await openList(page);
    await addText(page, '100 g spaghetti');
    await openAdd(page, 'garlic-pasta');
    const d = dlg(page);
    assert.equal(await d.getByRole('spinbutton', { name: 'Servings' }).inputValue(), '4');
    // the lines as the server previews them
    assert.deepEqual(await d.locator('.shop-add-items > .shop-add-item').evaluateAll((els) => els.map((e) => [e.dataset.lineId, e.dataset.effect, e.querySelector('.shop-add-text').textContent])),
      [['r0-l2', 'new', '3 cloves garlic'], ['r0-l3', 'merge', '200 g spaghetti']]);
    assert.equal(await d.locator('.shop-add-item[data-line-id="r0-l3"] .shop-add-merge').textContent(), 'On the list: 100 g spaghetti →  becomes 300 g spaghetti');
    assert.equal(await d.locator('.shop-add-item[data-line-id="r0-l3"] .shop-add-aisle').textContent(), 'Pasta, rice & grains');
    // the staples are left out; one is added back
    const staples = d.getByRole('region', { name: /Staples, left out/ });
    assert.deepEqual(await staples.locator('.shop-add-chip').evaluateAll((els) => els.map((e) => e.getAttribute('aria-label'))), ['Add olive oil (2 tbsp) back', 'Add salt (1 tsp) back']);
    await staples.getByRole('button', { name: 'Add olive oil (2 tbsp) back' }).click();
    assert.equal(await d.getByRole('checkbox', { name: '2 tbsp olive oil staple' }).isChecked(), true);
    await d.getByRole('button', { name: 'Add 3 items' }).click();
    await toast(page, 'Added to Groceries.').getByRole('button', { name: 'Show list' }).click();
    await page.getByRole('heading', { name: 'Groceries', level: 1 }).waitFor();
    const commit = await waitWrite(writes, (w) => /\/recipes$/.test(w.path));
    assert.equal(commit.status, 200);
    assert.deepEqual(commit.body.include, ['r0-l1']);
    assert.deepEqual(commit.body.learned, { aisles: [], conversions: [] });
    assert.deepEqual([commit.response.added.length, commit.response.raised, commit.response.skipped], [1, [], []]);
    await line(page, '300 g spaghetti').waitFor();
    assert.deepEqual(await texts(page), ['2 tbsp olive oil', '3 cloves garlic (minced)', '300 g spaghetti']);
    const recipes = page.getByRole('region', { name: 'Recipes on this list' });
    await recipes.getByRole('link', { name: 'Garlic Pasta' }).waitFor();
    assert.match(await recipes.locator('.shop-recipe').textContent(), /Garlic Pasta4 servings · 3 lines/);
    assert.match(await page.getByRole('region', { name: 'Staples skipped' }).textContent(), /salt/);

    // the recipe again: raised by default, its lines follow and cannot be left out
    await openAdd(page, 'garlic-pasta');
    const present = d.locator('.shop-add-present');
    assert.match(await present.locator('legend').textContent(), /This recipe is on the list already \(4 servings\)\./);
    assert.equal(await present.getByRole('radio', { name: /Raise it to 8 servings/ }).isChecked(), true);
    assert.match(await d.locator('.shop-add-group-title').first().textContent(), /^Will change on the list · the recipe in all, amounts for 8 servings \(×2\)$/);
    assert.equal(await d.locator('.shop-add-items input[type=checkbox]:not(:disabled)').count(), 0, 'the lines of a raise are not choices');
    await d.getByRole('button', { name: /^Add \d+ items?$/ }).click();
    await toast(page, 'Added to Groceries.').waitFor();
    const raise = await waitWrite(writes, (w) => /\/recipes$/.test(w.path) && w.response?.raised?.length);
    assert.equal(raise.status, 200);
    assert.deepEqual([raise.response.added, raise.response.raised.length], [[], 1]);
    await openList(page);
    await line(page, '500 g spaghetti').waitFor();
    assert.match(await recipes.locator('.shop-recipe').textContent(), /Garlic Pasta8 servings/);

    // rescale to 2 servings from the recipe's menu
    await recipes.getByRole('button', { name: 'Actions for Garlic Pasta' }).click();
    await page.getByRole('menuitem', { name: 'Change servings…' }).click();
    const sh = page.getByRole('dialog', { name: 'Servings of “Garlic Pasta”' });
    await sh.getByRole('spinbutton', { name: 'Servings' }).fill('2');
    await sh.getByRole('button', { name: 'Save' }).click();
    await toast(page, 'Garlic Pasta: now 2 servings.').waitFor();
    await line(page, '200 g spaghetti').waitFor();
    const rescale = await waitWrite(writes, (w) => w.method === 'PATCH' && /\/recipes\//.test(w.path));
    assert.equal(rescale.status, 200);
    assert.equal(typeof rescale.body.expected_revision, 'number', 'with the list revision');
    assert.equal(rescale.response.rescaled.length, 1);

    // the recipe file changes: the list says so, and refresh reads it again at the same servings
    const pasta = await (await page.request.get('/api/recipes/garlic-pasta/cook')).text();
    await pushRecipe(page, server, 'garlic-pasta.cook', pasta.replace('@spaghetti{200%g}', '@spaghetti{300%g}'));
    await page.reload();
    await page.getByRole('heading', { name: 'Groceries', level: 1 }).waitFor();
    await recipes.locator('.shop-recipe-changed', { hasText: 'changed since it was added' }).waitFor();
    await recipes.getByRole('button', { name: 'Actions for Garlic Pasta' }).click();
    await page.getByRole('menuitem', { name: 'Refresh from the recipe' }).click();
    await toast(page, '“Garlic Pasta” is up to date with the recipe.').waitFor();
    await line(page, '250 g spaghetti').waitFor();
    assert.equal(await recipes.locator('.shop-recipe-changed').count(), 0);

    // remove: its share comes off, the line typed by hand stays
    await recipes.getByRole('button', { name: 'Actions for Garlic Pasta' }).click();
    await page.getByRole('menuitem', { name: 'Remove from the list…' }).click();
    await page.getByRole('dialog', { name: 'Remove “Garlic Pasta” from the list?' }).getByRole('button', { name: 'Remove' }).click();
    await toast(page, '“Garlic Pasta” is off the list.').waitFor();
    await line(page, '100 g spaghetti').waitFor();
    assert.deepEqual(await texts(page), ['100 g spaghetti']);
    assert.match(await recipes.textContent(), /No recipes yet/);
    const removed = await waitWrite(writes, (w) => w.method === 'DELETE' && /\/recipes\//.test(w.path));
    assert.match(removed.path, /\?expected_revision=\d+$/);
    assert.equal(removed.response.removed.length, 1);
  }));

test('questions: a known conversion taken as suggested, amounts kept apart; a recipe reference expanded into its ingredients', { skip }, () =>
  withRealPage(SHOP, async ({ page, server }) => {
    const writes = recordWrites(page);
    // the household has a conversion the AI proposed: 1 head of garlic is 10 cloves
    await server.post('/__test/shopping/conversion', { food_key: 'garlic', from_unit: 'head', to_unit: 'clove', factor: 10 });
    await openList(page);
    await addText(page, '1 head garlic');
    await addText(page, '2 onions');
    await openAdd(page, 'garlic-pasta');
    const d = dlg(page);
    const q = d.locator('.shop-add-item[data-line-id="r0-l2"]').getByRole('group', { name: /^Combine 1 head and 3 cloves garlic\?/ });
    const use = q.getByRole('radio', { name: /^Use “/ });
    assert.equal(await use.isChecked(), true, 'the suggestion is preselected');
    assert.equal(await q.locator('.shop-add-tag.is-ai').count(), 0, 'known, not from the AI in this preview');
    const suggested = (await use.locator('xpath=..').textContent()).match(/Use “(.+)”/)[1];
    await d.getByRole('button', { name: /^Add \d+ items?$/ }).click();
    await toast(page, 'Added to Groceries.').waitFor();
    assert.deepEqual((await waitWrite(writes, (w) => /\/recipes$/.test(w.path))).body.answers, { q1: { use: 'suggestion' } });
    await openList(page);
    await line(page, suggested).waitFor();
    assert.equal(await line(page, suggested).locator('.shop-question').count(), 0);

    // a recipe with onions by the cup: kept apart (no suggestion), said so on the line
    await pushRecipe(page, server, 'onion-soup.cook', '---\ntitle: Onion Soup\nservings: 2\n---\n\nSoften @onion{1%cup}(sliced) in @butter{30%g}.\n');
    await openAdd(page, 'onion-soup');
    const oq = d.locator('.shop-add-item[data-line-id="r0-l1"]').getByRole('group', { name: /^Combine 2 and 1 cup onions\?/ });
    assert.equal(await oq.getByRole('radio', { name: 'Keep apart' }).isChecked(), true, 'no suggestion: kept apart');
    await d.getByRole('button', { name: /^Add \d+ items?$/ }).click();
    await toast(page, 'Added to Groceries.').waitFor();
    await openList(page);
    const onions = page.locator('.shop-line', { hasText: 'onion' });
    await onions.locator('.shop-apart', { hasText: 'kept apart: the units cannot be added up safely' }).waitFor();
    assert.equal(await onions.locator('.shop-question').count(), 0, 'answered "apart": it asks no more');

    // a reference to Bread: its ingredients instead, nested under it, and both on the list
    await pushRecipe(page, server, 'garlic-bread.cook', '---\ntitle: Garlic Bread\nservings: 2\n---\n\nSlice @./bread{1} and spread with @butter{20%g}.\n');
    await openAdd(page, 'garlic-bread');
    const ref = d.locator('.shop-add-item', { has: page.locator('.shop-add-ref') });
    await ref.getByRole('button', { name: 'Add its ingredients instead' }).click();
    const sub = ref.locator('.shop-add-sub');
    await sub.waitFor();
    await page.waitForFunction(() => !document.querySelector('.shop-add-lines.is-updating'));
    assert.match(await sub.locator('.shop-add-sub-title').textContent(), /^Bread · 1 serving$/);
    const subLines = await sub.locator('.shop-add-text').allTextContents();
    assert.ok(subLines.some((t) => /flour/.test(t)) && subLines.some((t) => /yeast/.test(t)), JSON.stringify(subLines));
    const preview = writes.length; // the preview is not a write; the commit is
    await d.getByRole('button', { name: /^Add \d+ items?$/ }).click();
    await toast(page, 'Added to Groceries.').waitFor();
    const c = await waitWrite(writes, (w) => /\/recipes$/.test(w.path), preview);
    assert.equal(c.status, 200, JSON.stringify(c.response));
    assert.equal(c.body.recipes[0].expand.length, 1);
    await openList(page);
    const recipes = page.getByRole('region', { name: 'Recipes on this list' });
    await recipes.getByRole('list', { name: 'Added with Garlic Bread' }).getByText('Bread').waitFor();
    await page.locator('.shop-line', { hasText: 'flour' }).first().waitFor();
  }));

test('a removed line: the preview says so, ticking adds it again, the rest stays off and the toast says so', { skip }, () =>
  withRealPage(SHOP, async ({ page }) => {
    const writes = recordWrites(page);
    await openList(page);
    await addText(page, '100 g spaghetti');
    await addText(page, '2 cloves garlic');
    for (const t of ['100 g spaghetti', '2 cloves garlic']) {
      await page.getByRole('button', { name: `Change ${t}` }).click();
      await page.getByRole('dialog', { name: `Change “${t}”` }).getByRole('button', { name: 'Delete' }).click();
      await toast(page, `Deleted “${t}”.`).waitFor();
    }
    await openAdd(page, 'garlic-pasta');
    const d = dlg(page);
    for (const id of ['r0-l2', 'r0-l3']) {
      const it = d.locator(`.shop-add-item[data-line-id="${id}"]`);
      assert.equal(await it.getAttribute('data-effect'), 'removed');
      assert.equal(await it.locator('input[type=checkbox]').isChecked(), false);
      assert.equal(await it.locator('.shop-add-removed').textContent(), 'You removed this from the list. Tick it to add it again.');
    }
    await d.getByRole('checkbox', { name: '200 g spaghetti' }).check();
    await d.getByRole('button', { name: 'Add 1 item' }).click();
    await toast(page, 'Added to Groceries. 1 line you removed from the list stays off.').waitFor();
    const c = await waitWrite(writes, (w) => /\/recipes$/.test(w.path));
    assert.deepEqual(c.body.include, ['r0-l3']);
    assert.deepEqual(c.response.skipped.map((x) => [x.line_id, x.reason]), [['r0-l2', 'removed']]);
    assert.deepEqual(await texts(page), ['300 g spaghetti'], 'the removed line came back with the recipe’s amount');
  }));

test('two browsers: polling shows a change made in the other; a stale revision (409) reads the list again and says so', { skip }, () =>
  withRealPage({ ...SHOP, allowHttp: [409] }, async ({ page, server, context }) => {
    await openList(page);
    await addText(page, '3 apples');
    // a second browser, logged in as someone else
    const other = await context.browser().newContext({ baseURL: server.url });
    try {
      assert.equal((await other.request.post('/__test/login', { data: { uid: 'bob' } })).status(), 200);
      const csrf = (await (await other.request.get('/api/me')).json()).csrf;
      const h = { 'x-csrf-token': csrf, 'content-type': 'application/json' };
      const r = await other.request.post('/api/shopping/lists/default/items', { headers: h, data: { text: '1 l milk' } });
      assert.equal(r.status(), 200);
      // within a poll (5 s) the first page shows it, without a reload
      await line(page, '1 l milk').waitFor({ timeout: 12000 });
      // the sheet is open on the apples while the other browser changes them
      const apples = (await detail(page)).items.find((i) => i.food_key === 'apple');
      await page.getByRole('button', { name: 'Change 3 apples' }).click();
      const sheet = page.getByRole('dialog', { name: 'Change “3 apples”' });
      const p = await other.request.patch(`/api/shopping/items/${apples.id}`, { headers: h, data: { note: 'the green ones', expected_revision: apples.revision } });
      assert.equal(p.status(), 200);
      await sheet.getByRole('textbox', { name: 'Amount' }).fill('5');
      await sheet.getByRole('button', { name: 'Save' }).click();
      await toast(page, 'This list was changed somewhere else, so it was loaded again.').waitFor();
      await line(page, '3 apples').locator('.shop-note', { hasText: 'the green ones' }).waitFor();
      assert.equal((await detail(page)).items.find((i) => i.food_key === 'apple').display_text, '3 apples', 'the stale change was not saved');
    } finally {
      await other.close();
    }
  }));

test('"I always have garlic" in the Add dialog: a staple at once, Undo takes it back, marked again it is left out of the commit', { skip }, () =>
  withRealPage(SHOP, async ({ page }) => {
    const writes = recordWrites(page);
    await openList(page);
    await openAdd(page, 'garlic-pasta');
    const d = dlg(page);
    const ids = () => d.locator('.shop-add-items > .shop-add-item').evaluateAll((els) => els.map((e) => e.dataset.lineId));
    const settled = () => page.waitForFunction(() => !document.querySelector('.shop-add-lines.is-updating'));
    assert.deepEqual(await ids(), ['r0-l2', 'r0-l3']);
    await d.getByRole('button', { name: 'I always have garlic' }).click();
    await d.locator('.shop-add-marked', { hasText: 'Garlic is a staple now. It is left out of this add and of later ones.' }).waitFor();
    await settled();
    const put = await waitWrite(writes, (w) => w.method === 'PUT' && /\/staples\//.test(w.path));
    assert.deepEqual([put.path, put.status, put.response.food_key], ['/api/shopping/staples/garlic', 200, 'garlic']);
    // the server's preview: garlic is a skipped staple now
    assert.deepEqual(await ids(), ['r0-l3']);
    await d.getByRole('button', { name: /^Add garlic \(3 cloves\) back$/ }).waitFor();
    assert.equal(await d.locator('.shop-add-go').textContent(), 'Add 1 item');
    // Undo: no staple, the line back and chosen
    await d.getByRole('button', { name: 'Undo: garlic is not a staple' }).click();
    await page.waitForFunction(() => !document.querySelector('.shop-add-marked'));
    await settled();
    const del = await waitWrite(writes, (w) => w.method === 'DELETE' && /\/staples\//.test(w.path));
    assert.deepEqual([del.path, del.status, del.response], ['/api/shopping/staples/garlic', 200, { deleted: 'garlic' }]);
    assert.deepEqual(await ids(), ['r0-l2', 'r0-l3']);
    assert.equal(await d.locator('.shop-add-item[data-line-id="r0-l2"] input[type=checkbox]').isChecked(), true);
    assert.ok(!(await call(page, 'GET', '/api/shopping/staples')).body.staples.some((x) => x.food_key === 'garlic'));
    // marked again and added: garlic is not on the list, and stays a staple
    await d.getByRole('button', { name: 'I always have garlic' }).click();
    await d.locator('.shop-add-marked').waitFor();
    await settled();
    await d.getByRole('button', { name: 'Add 1 item' }).click();
    await toast(page, 'Added to Groceries.').waitFor();
    const commit = await waitWrite(writes, (w) => /\/recipes$/.test(w.path));
    assert.equal(commit.status, 200, JSON.stringify(commit.response));
    assert.deepEqual(await texts(page), ['200 g spaghetti']);
    assert.ok((await call(page, 'GET', '/api/shopping/staples')).body.staples.some((x) => x.food_key === 'garlic'));
    await openList(page);
    await line(page, '200 g spaghetti').waitFor();
    assert.match(await page.getByRole('region', { name: 'Staples skipped' }).textContent(), /garlic/);
  }));

test('switched off: no entry, the pages say so, no "Add to list", the API answers feature_off', { skip }, () =>
  withRealPage({ allowHttp: [403] }, async ({ page }) => {
    await page.locator('.menu-button').waitFor();
    assert.equal(await page.locator('.shop-link').isVisible(), false, 'the entry is hidden');
    await page.locator('.menu-button').click();
    assert.equal(await page.getByRole('menuitem', { name: 'Shopping list' }).count(), 0);
    await page.keyboard.press('Escape');
    await page.evaluate(() => { location.hash = '#/shopping'; });
    await page.getByRole('heading', { name: 'Not available', level: 1 }).waitFor();
    assert.match(await page.locator('.not-allowed').textContent(), /shopping lists are switched off on this server/);
    await page.evaluate(() => { location.hash = '#/r/garlic-pasta'; });
    await page.locator('.recipe-actions').first().waitFor();
    assert.equal(await page.getByRole('button', { name: 'Add to list' }).count(), 0);
    const r = await call(page, 'GET', '/api/shopping/lists');
    assert.equal(r.status, 403);
    assert.deepEqual([r.body.error.code, r.body.error.feature], ['feature_off', 'shopping']);
  }));
