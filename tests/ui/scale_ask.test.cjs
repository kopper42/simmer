'use strict';
// Scale (views/recipe-scale.js, a sheet) and Ask (views/recipe-ask.js, a drawer / bottom sheet),
// opened from the recipe page: linear and smart scaling, "Save as new recipe" from a scaled
// result, and Q&A with the history limits.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
after(closeBrowser);

/** Open the Scale sheet on the recipe page and return it. */
async function openScale(page, title = 'Bread') {
  await page.getByRole('heading', { name: title, level: 1 }).waitFor();
  await page.getByRole('button', { name: 'Scale', exact: true }).click();
  const d = page.getByRole('dialog', { name: 'Scale' });
  await d.waitFor();
  return d;
}
/** Open the Ask panel on the recipe page and return it. */
async function openAsk(page, title = 'Bread') {
  await page.getByRole('heading', { name: title, level: 1 }).waitFor();
  await page.getByRole('button', { name: 'Ask', exact: true }).click();
  const d = page.getByRole('dialog', { name: 'Ask about this recipe' });
  await d.waitFor();
  return d;
}
const askBtn = (d) => d.getByRole('button', { name: 'Ask', exact: true });
/** The scale requests the stub got, oldest first. */
const scaleReqs = (stub) => stub.log.filter((r) => r.method === 'POST' && /\/scale$/.test(r.path));
/** The comparison table as [name, original, scaled, source] rows (an editable cell reads as its value and unit). */
const cmpRows = (d) => d.locator('table.cmp tbody tr').evaluateAll((trs) => trs.map((tr) => [...tr.cells].map((c) => {
  const box = c.querySelector('input.scale-edit');
  return box ? (box.value + (c.querySelector('.scale-unit')?.textContent || '')) : c.textContent;
})));
/** Wait until the result shows factor `f`. */
const factorShown = (d, f) => d.locator('.scale-factor > [aria-hidden="true"]', { hasText: new RegExp(`^× ${String(f).replace('.', '\\.')}$`) }).waitFor();

test('servings is the default: the stepper scales live, without a Scale button, and the factor is announced', () =>
  withPage({ hash: '#/r/bread' }, async ({ page, stub }) => {
    const d = await openScale(page);
    assert.equal(await d.locator('.scale-note').textContent(), 'Scale this recipe by servings, by a factor or to an amount you have. View only: nothing is saved.');
    assert.deepEqual(await d.getByRole('radiogroup', { name: 'Scale by' }).getByRole('radio').allTextContents(), ['Servings', 'Factor', 'Ingredient']);
    // by weight is the recipe page's choice (scale_weights.test.cjs): no control here, and as written no line about it
    assert.equal(await d.getByRole('radiogroup', { name: 'By weight' }).count(), 0);
    assert.equal(await d.getByRole('button', { name: 'By weight', exact: true }).count(), 0);
    assert.equal(await d.locator('.scale-weights-note').count(), 0);
    assert.equal(await d.getByRole('radio', { name: 'Servings' }).getAttribute('aria-checked'), 'true');
    assert.equal(await d.getByLabel('Servings', { exact: true }).inputValue(), '2');
    assert.match(await d.locator('.hint', { hasText: 'The recipe makes' }).textContent(), /^The recipe makes 2\.$/);
    assert.equal(await d.getByRole('button', { name: 'Scale', exact: true }).count(), 0, 'linear scaling needs no button');
    assert.equal(scaleReqs(stub).length, 0, 'the recipe as it is is not asked for');
    await d.getByRole('button', { name: 'More servings' }).click();
    await factorShown(d, 1.5);
    assert.deepEqual(scaleReqs(stub).map((r) => r.body), [{ mode: 'linear', servings: 3 }]);
    assert.deepEqual((await cmpRows(d))[0], ['flour', '500 g', '750 g', '']);
    assert.match(await d.locator('.scale-summary').textContent(), /Linear factor 1\.500 · mode linear · 2 → 3 servings/);
    await page.waitForFunction(() => document.querySelector('[data-announcer=polite]')?.textContent === 'Scaled by 1.5.');
    // typing is debounced: one request for the final value
    await d.getByLabel('Servings', { exact: true }).fill('');
    await d.getByLabel('Servings', { exact: true }).pressSequentially('10');
    await factorShown(d, 5);
    assert.deepEqual(scaleReqs(stub).slice(1).map((r) => r.body), [{ mode: 'linear', servings: 10 }]);
    // the stepper is reachable and works from the keyboard
    await d.getByRole('button', { name: 'Fewer servings' }).focus();
    await page.keyboard.press('Enter');
    await factorShown(d, 4.5);
    assert.equal(await d.getByRole('button', { name: 'Fewer servings' }).getAttribute('aria-controls'), await d.getByLabel('Servings', { exact: true }).getAttribute('id'));
    assert.equal(await d.locator('.scale-result').evaluate((n) => !!n.closest('[aria-live], [role=status], [role=log], [role=alert]')), false);
  }));

test('factor: chips and a free number; a factor out of range is refused in place, not sent', () =>
  withPage({ hash: '#/r/bread' }, async ({ page, stub }) => {
    const d = await openScale(page);
    await d.getByRole('radio', { name: 'Factor' }).click();
    const chips = d.getByRole('group', { name: 'Common factors' }).getByRole('button');
    assert.deepEqual(await chips.allTextContents(), ['×½', '×¾', '×1½', '×2', '×3']);
    await chips.filter({ hasText: '×½' }).click();
    await factorShown(d, 0.5);
    assert.equal(await chips.filter({ hasText: '×½' }).getAttribute('aria-pressed'), 'true');
    assert.equal(await d.getByLabel('Factor', { exact: true }).inputValue(), '0.5');
    assert.deepEqual(scaleReqs(stub).map((r) => r.body), [{ mode: 'linear', factor: 0.5 }]);
    assert.deepEqual((await cmpRows(d))[1], ['water', '350 ml', '175 ml', '']);
    await d.getByLabel('Factor', { exact: true }).fill('2.5');
    await factorShown(d, 2.5);
    assert.equal(await chips.filter({ hasText: '×½' }).getAttribute('aria-pressed'), 'false');
    await d.getByLabel('Factor', { exact: true }).fill('25');
    const factor = d.getByLabel('Factor', { exact: true });
    await page.waitForFunction(() => document.querySelector('input[name=factor]').getAttribute('aria-invalid') === 'true');
    assert.match(await factor.evaluate((t) => t.getAttribute('aria-describedby').split(' ').map((id) => document.getElementById(id).textContent).join(' ')), /Enter a factor from 0\.05 to 20\./);
    await page.waitForTimeout(500);
    assert.equal(scaleReqs(stub).length, 2, 'nothing is sent for a factor the server refuses');
    assert.equal(await d.locator('table.cmp').count(), 0);
  }));

test('ingredient: occurrence selection, live result table, scaled preview', () =>
  withPage({ hash: '#/r/bread' }, async ({ page, stub }) => {
    const d = await openScale(page);
    await d.getByRole('radio', { name: 'Ingredient', exact: true }).click();
    const anchor = d.getByLabel('Ingredient', { exact: true });
    const options = await anchor.locator('option').allTextContents();
    assert.deepEqual(options, ['flour (500 g) · step 1', 'water (350 ml)', 'yeast (7 g)', 'salt (10 g)', 'flour (20 g) · step 2']);
    await anchor.selectOption({ label: 'flour (20 g) · step 2' });
    assert.match(await d.locator('.hint', { hasText: 'The recipe uses' }).textContent(), /The recipe uses 20 g\./);
    await d.getByLabel('Amount you have').fill('40 g');
    await d.locator('table.cmp').waitFor();
    const [req] = await waitForRequests(stub, 'POST', /\/scale$/);
    assert.deepEqual(req.body, { mode: 'linear', occurrence: 4, quantity: '40 g' });
    const rows = await cmpRows(d);
    assert.deepEqual(rows[0], ['flour', '500 g', '1000 g', '']);
    assert.deepEqual(rows[4], ['flour', '20 g', '40 g', '']);
    assert.deepEqual(await d.locator('table.cmp thead th').allTextContents(), ['Ingredient', 'Original', 'Scaled', 'Source']);
    assert.match(await d.locator('.scale-summary').textContent(), /Linear factor 2\.000 · mode linear/);
    assert.equal(await d.locator('.scale-factor > [aria-hidden="true"]').textContent(), '× 2');
    assert.equal(await d.locator('.scale-factor .vh').textContent(), 'factor 2', 'a screen reader hears "factor 2", not "times 2"');
    assert.equal(await d.locator('.disclaimer').count(), 0, 'plain linear has no disclaimer');
    assert.deepEqual(await d.locator('.scale-preview ul.ingredients li').allTextContents(), ['1000 g flour', '700 ml water', '14 g yeast', '20 g salt', '40 g flour']);
    assert.match(await d.locator('.scale-preview ol.steps').textContent(), /Mix 1000 g flour, 700 ml water/);
    assert.equal(await d.getByRole('button', { name: 'Save as new recipe' }).count(), 0, 'logged out: no save');
    assert.equal(await d.getByRole('button', { name: 'Refine with AI' }).count(), 0, 'logged out: no AI');
    // nothing on the page changed, and the sheet closes with Escape, focus back on "Scale"
    await page.keyboard.press('Escape');
    await d.waitFor({ state: 'detached' });
    assert.equal(await page.evaluate(() => document.activeElement.textContent), 'Scale');
    assert.deepEqual(await page.locator('main ul.ingredients li').first().textContent(), '500 g flour');
  }));

test('a late answer to an older input is dropped', () =>
  withPage({ hash: '#/r/bread' }, async ({ page, stub }) => {
    const d = await openScale(page);
    const release = stub.holdScale();
    await d.getByLabel('Servings', { exact: true }).fill('3');
    await waitForRequests(stub, 'POST', /\/scale$/);
    await d.locator('.scale-busy:not([hidden])').waitFor();
    await d.getByLabel('Servings', { exact: true }).fill('5');
    await factorShown(d, 2.5);
    release();
    await page.waitForTimeout(300);
    assert.equal(await d.locator('.scale-factor > [aria-hidden="true"]').textContent(), '× 2.5', 'the answer for 3 servings arrived last but is not shown');
    assert.equal(await d.locator('.scale-busy').isHidden(), true);
  }));

test('linear scale errors (400) are shown', () =>
  withPage({ hash: '#/r/bread', allowHttp: [400] }, async ({ page }) => {
    const d = await openScale(page);
    await d.getByRole('radio', { name: 'Ingredient', exact: true }).click();
    await d.getByLabel('Amount you have').fill('lots');
    await d.locator('.banner', { hasText: 'cannot parse quantity "lots"' }).waitFor();
    await d.getByLabel('Amount you have').fill('');
    await d.locator('.scale-idle', { hasText: 'Enter the amount you have.' }).waitFor();
  }));

test('a recipe with nothing to scale says so', () =>
  withPage({ hash: '#/r/garlic-pasta' }, async ({ page, stub }) => {
    const d0 = JSON.parse(JSON.stringify(stub.resolve('garlic-pasta')));
    for (const i of d0.ingredients) { i.quantity = null; i.quantity_value = null; }
    stub.addRecipe(d0);
    await page.reload();
    await page.waitForFunction(() => document.documentElement.dataset.ready === 'true');
    const d = await openScale(page, 'Garlic Pasta');
    await d.getByRole('heading', { name: 'Nothing to scale' }).waitFor();
    assert.match(await d.textContent(), /No scalable quantities in this recipe\./);
    assert.equal(await d.getByRole('radio').count(), 0);
  }));

test('a recipe without numeric servings starts on Factor', () =>
  withPage({ hash: '#/r/bread' }, async ({ page, stub }) => {
    Object.assign(stub.recipes.get('0e2a9b71-8c6d-5cd5-9b75-116c4a2a1fe8'), { servings: null, servings_text: null });
    await page.reload(); // the page may have asked for the recipe already
    const d = await openScale(page);
    assert.deepEqual(await d.getByRole('radiogroup', { name: 'Scale by' }).getByRole('radio').allTextContents(), ['Factor', 'Ingredient']);
    assert.equal(await d.getByRole('radio', { name: 'Factor' }).getAttribute('aria-checked'), 'true');
  }));

test('Refine with AI: offered by the rules; the AI result is a diff against the linear one', async () => {
  await withPage({ hash: '#/r/bread' }, async ({ page }) => {
    const d = await openScale(page);
    await d.getByRole('button', { name: 'More servings' }).click();
    await d.locator('table.cmp').waitFor();
    // the AI needs a login on this server (can.ai): no refine, and no mode to choose
    assert.equal(await d.getByRole('button', { name: 'Refine with AI' }).count(), 0);
    assert.doesNotMatch(await d.textContent(), /Smart|AI/);
  });
  await withPage({ hash: '#/r/bread', login: 'alice' }, async ({ page, stub }) => {
    const d = await openScale(page);
    await d.getByLabel('Servings', { exact: true }).fill('4');
    await factorShown(d, 2);
    assert.match(await d.locator('.scale-refine-hint').textContent(), /salt, spices and raising agents/);
    const release = stub.holdScale();
    await d.getByRole('button', { name: 'Refine with AI' }).click();
    await d.locator('.busy-line', { hasText: 'the first call may take a while if the model is cold' }).waitFor();
    release();
    await d.getByRole('heading', { name: 'Refined with AI' }).waitFor();
    const reqs = scaleReqs(stub);
    assert.deepEqual(reqs[reqs.length - 1].body, { mode: 'ai', servings: 4 }, 'the same target, in AI mode');
    const labels = await d.locator('table.cmp tbody tr td:nth-child(4) span').allTextContents();
    assert.deepEqual(labels, ['model', 'fallback: heuristic rule', 'heuristic rule', 'heuristic rule', 'heuristic rule']);
    assert.match(await d.locator('table.cmp tbody tr td:nth-child(4) span').nth(1).getAttribute('title'), /out of bounds/);
    assert.match(await d.locator('table.cmp tbody tr').nth(1).textContent(), /model value out of bounds/);
    assert.match(await d.locator('.disclaimer').textContent(), /neither is a guarantee/i);
    assert.match(await d.locator('.scale-summary').textContent(), /mode ai · 2 → 4 servings · 1 fallback\(s\)/);
    // the stub's model keeps flour linear and changes the other four
    assert.deepEqual(await d.locator('table.cmp tbody tr.is-changed td:first-child').allTextContents(), ['water', 'yeast', 'salt', 'flour']);
    assert.match(await d.locator('.scale-diff-note').textContent(), /changed 4 of 5 amounts/);
    await d.getByLabel('Show only changes').check();
    assert.equal(await d.locator('table.cmp tbody tr:visible').count(), 4);
    await d.getByLabel('Show only changes').uncheck();
    assert.equal(await d.locator('table.cmp tbody tr:visible').count(), 5);
    await page.waitForFunction(() => document.querySelector('[data-announcer=polite]')?.textContent === 'Refined with AI. Scaled by 2.');
    await d.getByRole('button', { name: 'Back to the linear result' }).click();
    await d.getByRole('heading', { name: 'Result' }).waitFor();
    assert.equal(await d.locator('tr.is-changed').count(), 0);
  });
});

test("Refine with AI: the cook's notes go with the request, a lower factor is explained, advice shows as suggestions and is not saved", () =>
  withPage({ hash: '#/r/bread', login: 'alice' }, async ({ page, stub }) => {
    Object.assign(stub.recipes.get('0e2a9b71-8c6d-5cd5-9b75-116c4a2a1fe8'), { servings_text: '2 loaves' });
    await page.reload(); // the page may have asked for the recipe already
    const d = await openScale(page);
    await d.getByLabel('Servings', { exact: true }).fill('4');
    await factorShown(d, 2);
    const notes = d.getByLabel('Anything the model should know? (optional)');
    assert.equal(await notes.getAttribute('placeholder'), 'e.g. I have 3 eggs and one 9x13 pan');
    assert.equal(await notes.getAttribute('maxlength'), '500');
    assert.match(await d.locator('.scale-refine').textContent(), /can lower the factor/);
    await notes.fill('I have 10 g yeast and one big bowl');
    await d.getByRole('button', { name: 'Refine with AI' }).click();
    await d.getByRole('heading', { name: 'Refined with AI' }).waitFor();
    const reqs = scaleReqs(stub);
    assert.deepEqual(reqs[reqs.length - 1].body, { mode: 'ai', servings: 4, constraints: 'I have 10 g yeast and one big bowl' });
    assert.equal(await d.locator('.scale-reduced').textContent(), 'Factor reduced to 1.43 because you have 10 g yeast.');
    await page.waitForFunction(() => /Factor reduced to 1\.43 because you have 10 g yeast\./.test(document.querySelector('[data-announcer=polite]')?.textContent || ''));
    // a step note beside its step, marked as a suggestion
    const note = d.locator('.scale-preview ol.steps > li').first().locator('.scale-step-note');
    assert.equal(await note.textContent(), 'Suggestion for step 1: Use a larger bowl for the bigger batch.');
    assert.equal(await note.locator('.vh').textContent(), ' for step 1');
    // the practical amount under the scaled amount, in the table and in the preview
    assert.equal(await d.locator('table.cmp tbody tr').first().locator('.scale-practical').textContent(), 'about 714 g, weighed');
    assert.equal(await d.locator('.scale-preview li.ingredient[data-index="0"] .scale-practical').textContent(), 'about 714 g, weighed');
    assert.match(await d.locator('.scale-yield').textContent(), /^Yield: about 3 loaves \(suggested by the model\)$/);
    // an edited amount drops the advice that was about the scaled amount
    const flour = d.getByLabel('Scaled amount of flour in g').first();
    await flour.fill('700');
    await flour.press('Tab');
    assert.equal(await d.locator('table.cmp tbody tr').first().locator('.scale-practical').isHidden(), true);
    assert.equal(await d.locator('.scale-preview li.ingredient[data-index="0"] .scale-practical').count(), 0);
    assert.equal(await d.locator('.scale-preview .scale-step-note').count(), 1, 'the step note stays after an edit');
    await d.getByRole('button', { name: 'Save as new recipe' }).click();
    await page.getByRole('heading', { name: 'New recipe' }).waitFor();
    assert.equal(await page.inputValue('input[name=servings]'), 'about 3 loaves', 'the suggested yield wording');
    assert.match(await page.locator('.draft-notice').textContent(), /The yield “about 3 loaves” was suggested by the AI model; check the servings before you save\./);
    assert.ok(await page.locator('.draft-notice li', { hasText: 'The yield “about 3 loaves' }).isVisible(), 'a significant note starts open');
    const body = await page.inputValue('textarea[name=body]');
    assert.match(body, /^Mix @flour\{700%g\}/);
    assert.doesNotMatch(body, /larger bowl|Suggestion|weighed/, 'advice is never written into the recipe');
  }));

test('the Scaled column can be edited: the preview and "Save as new recipe" use the edited amount', () =>
  withPage({ hash: '#/r/bread', login: 'alice' }, async ({ page, stub }) => {
    const d = await openScale(page);
    await d.getByRole('button', { name: 'More servings' }).click();
    await factorShown(d, 1.5);
    const flour = d.getByLabel('Scaled amount of flour in g').first();
    assert.equal(await flour.inputValue(), '750');
    await flour.fill('800');
    await flour.press('Tab');
    assert.deepEqual((await cmpRows(d))[0], ['flour', '500 g', '800 g', 'edited']);
    assert.equal((await d.locator('.scale-preview ul.ingredients li').allTextContents())[0], '800 g flour');
    assert.match(await d.locator('.scale-preview ol.steps').textContent(), /Mix 800 g flour/);
    // a value that is not a number is not taken
    const water = d.getByLabel('Scaled amount of water in ml');
    await water.fill('lots');
    await water.press('Tab');
    assert.equal(await water.getAttribute('aria-invalid'), 'true');
    assert.equal((await d.locator('.scale-preview ul.ingredients li').allTextContents())[1], '525 ml water');
    await d.getByRole('button', { name: 'Save as new recipe' }).click();
    await page.getByRole('heading', { name: 'New recipe' }).waitFor();
    const body = await page.inputValue('textarea[name=body]');
    assert.match(body, /^Mix @flour\{800%g\}, @water\{525%ml\}/);
    assert.match(body, /@flour\{30%g\}/, 'the second flour keeps its scaled amount');
    assert.equal(await page.inputValue('input[name=servings]'), '3');
  }));

test('the last "Scale by" and value are remembered per recipe; openScale(recipe, { anchor }) opens on that ingredient', () =>
  withPage({ hash: '#/r/bread' }, async ({ page }) => {
    let d = await openScale(page);
    await d.getByRole('radio', { name: 'Factor' }).click();
    await d.getByRole('button', { name: '×3' }).click();
    await factorShown(d, 3);
    await page.keyboard.press('Escape');
    await d.waitFor({ state: 'detached' });
    d = await openScale(page);
    assert.equal(await d.getByRole('radio', { name: 'Factor' }).getAttribute('aria-checked'), 'true');
    assert.equal(await d.getByLabel('Factor', { exact: true }).inputValue(), '3');
    await factorShown(d, 3);
    await page.keyboard.press('Escape');
    await d.waitFor({ state: 'detached' });
    // the contract with the recipe page: an ingredient index preselects that occurrence
    await page.evaluate(async () => {
      const { openScale } = await import('/assets/js/views/recipe-scale.js');
      const r = await (await fetch('/api/recipes/bread')).json();
      openScale(r, { anchor: 4 });
    });
    d = page.getByRole('dialog', { name: 'Scale' });
    await d.waitFor();
    assert.equal(await d.getByRole('radio', { name: 'Ingredient', exact: true }).getAttribute('aria-checked'), 'true');
    assert.equal(await d.getByLabel('Ingredient', { exact: true }).inputValue(), '4');
    assert.equal(await d.getByLabel('Amount you have').inputValue(), '');
  }));

test('"Save as new recipe" from a scaled result opens a prefilled editor and creates a new recipe', () =>
  withPage({ hash: '#/r/bread', login: 'alice' }, async ({ page, stub }) => {
    const d = await openScale(page);
    await d.getByLabel('Servings', { exact: true }).fill('4');
    await factorShown(d, 2);
    await d.getByRole('button', { name: 'Save as new recipe' }).click();
    await page.getByRole('heading', { name: 'New recipe' }).waitFor();
    assert.equal(await page.inputValue('input[name=title]'), 'Bread (scaled)');
    assert.equal(await page.inputValue('input[name=servings]'), '4', 'servings scaled with the factor');
    const body = await page.inputValue('textarea[name=body]');
    assert.match(body, /^Mix @flour\{1000%g\}, @water\{700%ml\}/);
    assert.doesNotMatch(body, /title:/, 'the header is not part of the body');
    assert.deepEqual(await page.locator('[data-kind=tag]').evaluateAll((xs) => xs.map((x) => x.dataset.name)), ['baking']);
    const notice = await page.locator('.draft-notice').textContent();
    assert.match(notice, /This is a scaled copy of “Bread”\.\s*Check the amounts before you save; the original recipe is not changed\./);
    await page.locator('form button[type=submit]').click();
    await page.getByRole('heading', { name: 'Bread (scaled)', level: 1 }).waitFor();
    const post = stub.log.find((r) => r.method === 'POST' && r.path === '/api/recipes');
    assert.equal(post.body.title, 'Bread (scaled)');
    assert.equal(post.body.servings, 4);
    assert.match(post.body.body, /@flour\{40%g\}/);
    // the draft is consumed: a second "New recipe" starts empty
    await page.evaluate(() => { location.hash = '#/new/type'; });
    await page.getByRole('heading', { name: 'New recipe' }).waitFor();
    assert.equal(await page.inputValue('input[name=title]'), '');
  }));

test('"Save as new recipe" keeps the author, the link and a worded yield (scaled when trivial)', async () => {
  const BREAD = '0e2a9b71-8c6d-5cd5-9b75-116c4a2a1fe8';
  // a link and an author: both copied; "2 loaves" ×2 → "4 loaves"
  await withPage({ hash: '#/r/bread', login: 'alice' }, async ({ page, stub }) => {
    Object.assign(stub.recipes.get(BREAD), { servings_text: '2 loaves', author: 'Gran (Family Book)', source: 'https://example.com/bread' });
    await page.reload(); // the page may have asked for the recipe already
    const d = await openScale(page);
    await d.getByLabel('Servings', { exact: true }).fill('4');
    await factorShown(d, 2);
    await d.getByRole('button', { name: 'Save as new recipe' }).click();
    await page.getByRole('heading', { name: 'New recipe' }).waitFor();
    assert.equal(await page.inputValue('input[name=servings]'), '4 loaves');
    assert.equal(await page.inputValue('input[name=author]'), 'Gran (Family Book)');
    assert.equal(await page.inputValue('input[name=source]'), 'https://example.com/bread');
    await page.locator('form button[type=submit]').click();
    await page.getByRole('heading', { name: 'Bread (scaled)', level: 1 }).waitFor();
    const post = stub.log.find((r) => r.method === 'POST' && r.path === '/api/recipes');
    assert.equal(post.body.author, 'Gran (Family Book)');
    assert.equal(post.body.source, 'https://example.com/bread');
    assert.equal(post.body.metadata && post.body.metadata.servings, '4 loaves', JSON.stringify(post.body));
  });
  // the detail shows the author as source when the file has no source key: not copied as a link;
  // a yield that is not trivially numeric is not rewritten, and the editor says so
  await withPage({ hash: '#/r/bread', login: 'alice' }, async ({ page, stub }) => {
    Object.assign(stub.recipes.get(BREAD), { servings_text: '2-3 loaves', author: 'Gran', source: 'Gran' });
    await page.reload(); // the page may have asked for the recipe already
    const d = await openScale(page);
    await d.getByLabel('Servings', { exact: true }).fill('4');
    await factorShown(d, 2);
    await d.getByRole('button', { name: 'Save as new recipe' }).click();
    await page.getByRole('heading', { name: 'New recipe' }).waitFor();
    assert.equal(await page.inputValue('input[name=author]'), 'Gran');
    assert.equal(await page.inputValue('input[name=source]'), '', 'the author fallback is not a source');
    assert.equal(await page.inputValue('input[name=servings]'), '4', 'the scaled number of servings');
    assert.match(await page.locator('.draft-notice').textContent(), /The yield “2-3 loaves” was not scaled; check the servings before you save\./);
    assert.ok(await page.locator('.draft-notice li', { hasText: 'The yield “2-3 loaves' }).isVisible(), 'a significant note starts open');
    // the rule itself
    const y = await page.evaluate(async () => {
      const { scaledYield } = await import('/assets/js/views/recipe-scale.js');
      return [
        scaledYield({ servings: 15, servings_text: '15 rolls' }, 2), scaledYield({ servings: 12, servings_text: 'Makes 12 cookies' }, 0.5),
        scaledYield({ servings: 4, servings_text: '4' }, 1.5), scaledYield({ servings: 14, servings_text: '14–16 4-inch pancakes' }, 2),
        scaledYield({ servings: null, servings_text: 'about 2 cups' }, 2), scaledYield({ servings: 2, servings_text: null }, 3),
      ];
    });
    assert.deepEqual(y.map((x) => [x.servings, x.servings_text, !!x.warning]), [
      ['30', '30 rolls', false], ['6', 'Makes 6 cookies', false], ['6', null, false],
      ['28', null, true], ['', null, true], ['6', null, false],
    ]);
  });
});

test('ask: logged out it is not offered (can.ai); logged in renders the answer and sends history', async () => {
  await withPage({ hash: '#/r/bread' }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    assert.equal(await page.getByRole('button', { name: 'Ask', exact: true }).count(), 0);
  });
  await withPage({ hash: '#/r/bread', login: 'alice' }, async ({ page, stub }) => {
    const d = await openAsk(page);
    assert.match(await d.locator('.ask-note').textContent(), /AI answer, check it/);
    assert.equal(await page.evaluate(() => document.activeElement.name), 'question', 'focus starts in the question field');
    await d.getByLabel('Your question').fill('Can I use spelt?');
    await askBtn(d).click();
    const answer = d.locator('.bubble.assistant:not(.is-pending)');
    await answer.waitFor();
    assert.equal(await answer.innerHTML(), 'Yes. Use <strong>linguine</strong>; cook it for <em>9 minutes</em>.<br>• taste first');
    assert.equal(await d.locator('.msg-meta').first().textContent(), 'AI answer · stub-model');
    assert.equal(await d.locator('.bubble.user').textContent(), 'Can I use spelt?');
    assert.equal(await d.getByLabel('Your question').inputValue(), '');
    await d.getByLabel('Your question').fill('And rye?');
    await askBtn(d).click();
    await d.locator('.bubble.assistant:not(.is-pending)').nth(1).waitFor();
    const asks = stub.log.filter((r) => r.path.endsWith('/ask'));
    assert.deepEqual(asks[0].body, { question: 'Can I use spelt?', history: [] });
    assert.deepEqual(asks[1].body.history.map((h) => h.role), ['user', 'assistant']);
    assert.equal(asks[1].body.history[0].content, 'Can I use spelt?');
    assert.equal(await d.getByRole('log').getAttribute('aria-live'), 'polite');
    // closing and reopening the panel keeps the conversation
    await page.keyboard.press('Escape');
    await d.waitFor({ state: 'detached' });
    const d2 = await openAsk(page);
    assert.equal(await d2.locator('.bubble').count(), 4);
  });
});

test('ask: a busy line while waiting, and Ask is disabled', () =>
  withPage({ hash: '#/r/bread', login: 'alice' }, async ({ page, stub }) => {
    const d = await openAsk(page);
    let release;
    const gate = new Promise((r) => { release = r; });
    const orig = stub.route.bind(stub);
    stub.route = async (method, u, ...rest) => { if (u.pathname.endsWith('/ask')) await gate; return orig(method, u, ...rest); };
    await d.getByLabel('Your question').fill('Spelt?');
    await askBtn(d).click();
    await d.locator('.bubble.is-pending', { hasText: 'Thinking' }).waitFor();
    assert.equal(await d.getByRole('button', { name: 'Asking…' }).isDisabled(), true);
    await d.getByLabel('Your question').press('Enter');
    release();
    await d.locator('.bubble.assistant:not(.is-pending)').waitFor();
    assert.equal(stub.log.filter((r) => r.path.endsWith('/ask')).length, 1, 'one request at a time');
    assert.equal(await d.locator('.bubble.is-pending').count(), 0);
  }));

test('ask: the waiting line gives the learned wait when the server has one, and keeps its wording otherwise', () =>
  withPage({ hash: '#/r/bread', login: 'alice' }, async ({ page, stub }) => {
    const d = await openAsk(page);
    let release;
    let gate = new Promise((r) => { release = r; });
    const orig = stub.route.bind(stub);
    stub.route = async (method, u, ...rest) => { if (u.pathname.endsWith('/ask')) await gate; return orig(method, u, ...rest); };
    // nothing learned yet: the generic sentence stays
    await d.getByLabel('Your question').fill('Spelt?');
    await askBtn(d).click();
    const [status] = await waitForRequests(stub, 'GET', '/api/ai/status');
    assert.equal(status.query.task, 'ask');
    const pending = d.locator('.bubble.is-pending');
    await pending.waitFor();
    assert.match(await pending.textContent(), /may need a minute to load/);
    release();
    await pending.waitFor({ state: 'detached' });
    // learned, and the model idle: the estimate replaces it
    stub.aiStatus.ask = { state: 'cold', samples: 6, typical_secs: 21, upper_secs: 88 };
    gate = new Promise((r) => { release = r; });
    await d.getByLabel('Your question').fill('Rye?');
    await askBtn(d).click();
    await pending.filter({ hasText: 'usually about 20 seconds' }).waitFor();
    assert.equal((await pending.textContent()).trim(), 'Thinking… The model has been idle, so the first answer is slower: usually about 20 seconds, sometimes up to 1½ minutes.');
    release();
    await pending.waitFor({ state: 'detached' });
  }));

test('ask: the history sent follows the server limits (turns, characters, starts with a user turn)', () =>
  withPage({ hash: '#/r/bread', login: 'alice' }, async ({ page, stub }) => {
    const d = await openAsk(page);
    stub.askAnswer = 'a'.repeat(3000);
    for (let i = 1; i <= 6; i++) {
      await d.getByLabel('Your question').fill('question ' + i);
      await askBtn(d).click();
      await d.locator('.bubble.assistant:not(.is-pending)').nth(i - 1).waitFor();
    }
    const asks = stub.log.filter((r) => r.path.endsWith('/ask'));
    for (const a of asks) {
      const h = a.body.history;
      assert.ok(h.length <= 8, `at most 8 turns, got ${h.length}`);
      assert.ok(h.reduce((n, t) => n + t.content.length, 0) <= 16000, 'at most 16000 characters');
      if (h.length) assert.equal(h[0].role, 'user', 'starts with a user turn');
    }
    // 5 earlier exchanges of ~3010 characters each: only the last ones fit into 16000 characters
    assert.deepEqual(asks[5].body.history.filter((t) => t.role === 'user').map((t) => t.content), ['question 2', 'question 3', 'question 4', 'question 5']);
    const trim = await page.evaluate(async () => {
      const m = await import('/assets/js/views/recipe-ask.js');
      const h = Array.from({ length: 12 }, (_, i) => ({ role: i % 2 ? 'assistant' : 'user', content: 'x' }));
      m.trimHistory(h);
      const g = [{ role: 'assistant', content: 'x' }, { role: 'user', content: 'y' }];
      m.trimHistory(g);
      return { n: h.length, first: h[0].role, g: g.map((t) => t.role), limits: [m.ASK_MAX_TURNS, m.ASK_MAX_HISTORY_CHARS] };
    });
    assert.deepEqual(trim, { n: 8, first: 'user', g: ['user'], limits: [8, 16000] });
  }));

test('ask errors: 429 busy and 503 model unavailable', () =>
  withPage({ hash: '#/r/bread', login: 'alice', allowHttp: [429, 503] }, async ({ page, stub }) => {
    const d = await openAsk(page);
    stub.override('POST', /\/ask$/, 429, { error: { code: 'busy', message: 'the model is busy with another request' } });
    await d.getByLabel('Your question').fill('Spelt?');
    await askBtn(d).click();
    await d.locator('.banner', { hasText: 'Too many requests: the model is busy with another request' }).waitFor();
    stub.override('POST', /\/ask$/, 503, { error: { code: 'unavailable', message: 'the model server is unreachable' } });
    await askBtn(d).click();
    await d.locator('.banner', { hasText: 'Temporarily unavailable: the model server is unreachable' }).waitFor();
    assert.equal(await d.locator('.chat .bubble').count(), 0);
    assert.equal(await d.getByLabel('Your question').inputValue(), 'Spelt?', 'the question is kept for a retry');
    // the retry works and clears the error
    await askBtn(d).click();
    await d.locator('.bubble.assistant:not(.is-pending)').waitFor();
    assert.equal(await d.locator('.banner-error').count(), 0);
  }));
