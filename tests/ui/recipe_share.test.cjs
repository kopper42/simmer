'use strict';
// More > Share on the recipe page (views/recipe-share.js): the recipe as plain text (recipeText),
// sent through a fake navigator.share with or without the main picture, copied with a fake
// clipboard (and selected for copying by hand when the clipboard refuses), and "Save as PDF": the
// printed page without this server's code and address. By weight, the text carries the weights.
const { test, after } = require('node:test');
const { withPage, closeBrowser, assert } = require('./lib/harness.cjs');
const { detailFromSource } = require('./lib/stub-server.cjs');
after(closeBrowser);

const PASTA_TEXT = [
  'Garlic Pasta',
  '',
  'Quick weeknight pasta.',
  '',
  'Serves 4-6 people · Prep 10 min · Cook 15 min · Total 25 min',
  '',
  'Ingredients',
  '- 2 tbsp olive oil',
  '- 3 cloves garlic (minced)',
  '- 200 g spaghetti',
  '- 1 tsp salt',
  '',
  'Method',
  '',
  'Sauce',
  '1. Heat 2 tbsp olive oil in a large pan. Add 3 cloves garlic and stir for 2 minutes.',
  '',
  "Note: Don't burn the garlic.",
  '',
  'Pasta',
  '2. Boil 200 g spaghetti in pot for 10 minutes, then add 1 tsp salt.',
  '',
  'Source: Grandma',
].join('\n');

/**
 * Before the page loads: a fake navigator.share and canShare (`share: false` removes both, as on a
 * desktop browser without them) and a fake clipboard (`clipboard`: 'ok', 'refuse' or 'none').
 * What was shared lands in window.__shares (files as { name, type, size }); window.__shareAnswer
 * says how the next share ends: 'ok', 'abort' or 'fail'.
 */
async function install(page, { share = true, clipboard = 'ok' } = {}) {
  await page.addInitScript(({ share, clipboard }) => {
    window.__shares = [];
    window.__shareAnswer = 'ok';
    window.__copied = null;
    if (share) {
      Object.defineProperty(Navigator.prototype, 'share', { configurable: true, value: async (data) => {
        window.__shares.push({ title: data.title, text: data.text, files: (data.files || []).map((f) => ({ name: f.name, type: f.type, size: f.size })) });
        if (window.__shareAnswer === 'abort') throw new DOMException('Share canceled', 'AbortError');
        if (window.__shareAnswer === 'fail') throw new DOMException('Not allowed', 'NotAllowedError');
      } });
      Object.defineProperty(Navigator.prototype, 'canShare', { configurable: true, value: (data) => !!data && (data.files || []).every((f) => f instanceof File) });
    } else {
      delete Navigator.prototype.share;
      delete Navigator.prototype.canShare;
    }
    const cb = clipboard === 'none' ? undefined : { writeText: async (t) => { if (clipboard === 'refuse') throw new DOMException('Denied', 'NotAllowedError'); window.__copied = t; } };
    Object.defineProperty(Navigator.prototype, 'clipboard', { configurable: true, get: () => cb });
  }, { share, clipboard });
}

/**
 * Go to a recipe and wait for its title. The harness has loaded the page already, and a change of
 * hash alone runs no init script: the page is loaded again for install() to take effect.
 */
async function open(page, hash, title) {
  await page.goto('/' + hash);
  await page.reload();
  await page.waitForFunction(() => document.documentElement.dataset.ready === 'true');
  await page.getByRole('heading', { name: title, level: 1 }).waitFor();
}

const openMore = async (page) => {
  await page.getByRole('button', { name: 'More actions' }).click();
  return page.getByRole('menu', { name: 'More actions' });
};

/** More > Share; returns the dialog. */
async function openShare(page) {
  const menu = await openMore(page);
  await menu.getByRole('menuitem', { name: 'Share' }).click();
  const d = page.getByRole('dialog', { name: 'Share this recipe' });
  await d.waitFor();
  return d;
}

test('Share is in the More menu for a visitor who is not logged in, and the dialog shows the whole text', () =>
  withPage({}, async ({ page }) => {
    await install(page, { share: false });
    await open(page, '#/r/garlic-pasta', 'Garlic Pasta');
    const menu = await openMore(page);
    assert.deepEqual(await menu.getByRole('menuitem').allTextContents(), ['Download .cook', 'Share', 'Print', 'History']);
    assert.equal(await menu.getByRole('menuitem', { name: 'Share' }).locator('svg[data-icon="share"]').count(), 1);
    await menu.getByRole('menuitem', { name: 'Share' }).click();
    const d = page.getByRole('dialog', { name: 'Share this recipe' });
    await d.waitFor();
    const text = d.getByRole('textbox', { name: 'Text to send' });
    assert.equal(await text.inputValue(), PASTA_TEXT);
    assert.equal(await text.evaluate((t) => t.readOnly), true);
    assert.doesNotMatch(await text.inputValue(), /https?:|null|undefined/, 'no address of this server, nothing absent printed');
    // no share sheet in this browser: Copy as text leads, and has the focus
    assert.equal(await d.getByRole('button', { name: 'Share', exact: true }).count(), 0);
    const copy = d.getByRole('button', { name: 'Copy as text' });
    assert.match(await copy.getAttribute('class'), /btn-primary/);
    assert.equal(await copy.evaluate((b) => b === document.activeElement), true);
    assert.equal(await d.getByRole('button', { name: 'Save as PDF' }).count(), 1);
    assert.match(await d.textContent(), /choose “Save as PDF” as the printer/);
    await page.keyboard.press('Escape');
    await d.waitFor({ state: 'detached' });
    assert.equal(await page.getByRole('button', { name: 'More actions' }).evaluate((b) => b === document.activeElement), true, 'the focus goes back to the menu button');
  }));

// the picture tests start on the recipe: Home of the picture collection has a picture that fails on purpose
test('Share sends the text and the main picture as a file; unticked, the text alone', () =>
  withPage({ stub: { pictures: true }, hash: '#/r/garlic-pasta' }, async ({ page }) => {
    await install(page);
    await open(page, '#/r/garlic-pasta', 'Garlic Pasta');
    let d = await openShare(page);
    const share = d.getByRole('button', { name: 'Share', exact: true });
    assert.match(await share.getAttribute('class'), /btn-primary/);
    assert.doesNotMatch(await d.getByRole('button', { name: 'Copy as text' }).getAttribute('class'), /btn-primary/);
    const box = d.getByRole('checkbox', { name: 'Include the picture' });
    await box.waitFor();
    assert.equal(await box.isChecked(), true);
    assert.match(await d.locator('.share-pic .hint').textContent(), /Some apps send only the picture\. The text is copied as well, so you can paste it into the message\./);
    assert.equal(await box.getAttribute('aria-describedby'), await d.locator('.share-pic .hint').getAttribute('id'));
    await share.click();
    await d.waitFor({ state: 'detached' });
    let shares = await page.evaluate(() => window.__shares);
    assert.equal(shares.length, 1);
    assert.equal(shares[0].title, 'Garlic Pasta');
    assert.match(shares[0].text, /^Garlic Pasta\n\nQuick weeknight pasta\.\n/);
    assert.equal(shares[0].files.length, 1);
    assert.equal(shares[0].files[0].name, 'garlic-pasta.jpg');
    assert.equal(shares[0].files[0].type, 'image/jpeg');
    assert.ok(shares[0].files[0].size > 1000, 'the picture itself');
    // with a picture the text is on the clipboard too (apps that keep only the picture), and said so
    assert.equal(await page.evaluate(() => window.__copied), shares[0].text);
    await page.locator('.toast').filter({ hasText: 'The text is copied. Paste it if only the picture arrived.' }).waitFor();
    await page.evaluate(() => { window.__copied = null; });
    // unticked: the text only
    d = await openShare(page);
    await d.getByRole('checkbox', { name: 'Include the picture' }).uncheck();
    await d.getByRole('button', { name: 'Share', exact: true }).click();
    await d.waitFor({ state: 'detached' });
    shares = await page.evaluate(() => window.__shares);
    assert.equal(shares.length, 2);
    assert.deepEqual(shares[1].files, []);
    assert.equal(shares[1].text, shares[0].text);
    assert.equal(await page.evaluate(() => window.__copied), null, 'the text alone is not copied');
  }));

test('Share of a recipe without a picture has no picture box and sends the text', () =>
  withPage({}, async ({ page }) => {
    await install(page);
    await open(page, '#/r/garlic-pasta', 'Garlic Pasta');
    const d = await openShare(page);
    await page.waitForTimeout(150);
    assert.equal(await d.getByRole('checkbox').count(), 0);
    assert.equal(await d.getByRole('button', { name: 'Share', exact: true }).evaluate((b) => b === document.activeElement), true, 'Share has the focus');
    await d.getByRole('button', { name: 'Share', exact: true }).click();
    await d.waitFor({ state: 'detached' });
    const shares = await page.evaluate(() => window.__shares);
    assert.deepEqual(shares, [{ title: 'Garlic Pasta', text: PASTA_TEXT, files: [] }]);
  }));

test('a picture that cannot be fetched leaves the box out, and the text is shared alone', () =>
  withPage({ stub: { pictures: true }, hash: '#/r/garlic-pasta', allowHttp: [500] }, async ({ page }) => {
    await install(page);
    await open(page, '#/r/garlic-pasta', 'Garlic Pasta');
    await page.route('**/images/**', (route) => route.fulfill({ status: 500, body: 'no' }));
    const d = await openShare(page);
    await page.waitForTimeout(200);
    assert.equal(await d.getByRole('checkbox').count(), 0);
    await d.getByRole('button', { name: 'Share', exact: true }).click();
    await d.waitFor({ state: 'detached' });
    assert.deepEqual((await page.evaluate(() => window.__shares))[0].files, []);
  }));

test('a cancelled share is silent and keeps the dialog; another failure is said, and Copy as text is still at hand', () =>
  withPage({}, async ({ page }) => {
    await install(page);
    await open(page, '#/r/garlic-pasta', 'Garlic Pasta');
    const d = await openShare(page);
    await page.evaluate(() => { window.__shareAnswer = 'abort'; });
    await d.getByRole('button', { name: 'Share', exact: true }).click();
    await page.waitForFunction(() => window.__shares.length === 1);
    await page.waitForTimeout(100);
    assert.equal(await d.isVisible(), true, 'the dialog stays');
    assert.equal(await d.getByRole('alert').count(), 0, 'nothing said');
    assert.equal(await page.locator('#toasts .toast').count(), 0);
    await page.evaluate(() => { window.__shareAnswer = 'fail'; });
    await d.getByRole('button', { name: 'Share', exact: true }).click();
    const alert = d.getByRole('alert');
    await alert.waitFor();
    assert.match(await alert.textContent(), /Could not share.*Copy it as text instead\./);
    assert.equal(await d.isVisible(), true);
    // Copy as text from here
    await d.getByRole('button', { name: 'Copy as text' }).click();
    await d.waitFor({ state: 'detached' });
    assert.equal(await page.evaluate(() => window.__copied), PASTA_TEXT);
    assert.equal(await page.locator('#toasts .toast').textContent(), 'Recipe copied.');
  }));

test('without the share sheet, Copy as text copies; where the clipboard refuses or is missing, the text is selected to copy by hand', () =>
  withPage({}, async ({ page }) => {
    await install(page, { share: false, clipboard: 'refuse' });
    await open(page, '#/r/garlic-pasta', 'Garlic Pasta');
    let d = await openShare(page);
    await d.getByRole('button', { name: 'Copy as text' }).click();
    const said = d.getByRole('status').filter({ hasText: 'Copying is not allowed here' });
    await said.waitFor();
    assert.match(await said.textContent(), /The text is selected: copy it yourself/);
    const text = d.getByRole('textbox', { name: 'Text to send' });
    assert.equal(await text.evaluate((t) => t === document.activeElement), true);
    assert.equal(await text.evaluate((t) => t.value.slice(t.selectionStart, t.selectionEnd)), PASTA_TEXT);
    assert.equal(await page.locator('#toasts .toast').count(), 0);
    assert.equal(await d.isVisible(), true);
    await page.keyboard.press('Escape');
    await d.waitFor({ state: 'detached' });
  }));

test('no clipboard at all (plain http): the same way out', () =>
  withPage({}, async ({ page }) => {
    await install(page, { share: false, clipboard: 'none' });
    await open(page, '#/r/garlic-pasta', 'Garlic Pasta');
    const d = await openShare(page);
    await d.getByRole('button', { name: 'Copy as text' }).click();
    await d.getByRole('status').filter({ hasText: 'Copying is not allowed here' }).waitFor();
    const text = d.getByRole('textbox', { name: 'Text to send' });
    assert.equal(await text.evaluate((t) => t.value.slice(t.selectionStart, t.selectionEnd)), PASTA_TEXT);
  }));

test('without the share sheet, Copy as text copies the text and closes the dialog', () =>
  withPage({}, async ({ page }) => {
    await install(page, { share: false });
    await open(page, '#/r/garlic-pasta', 'Garlic Pasta');
    const d = await openShare(page);
    await d.getByRole('button', { name: 'Copy as text' }).click();
    await d.waitFor({ state: 'detached' });
    assert.equal(await page.evaluate(() => window.__copied), PASTA_TEXT);
    assert.equal(await page.locator('#toasts .toast').textContent(), 'Recipe copied.');
  }));

/** window.print replaced: counts calls and notes whether the page was set for sharing then. */
const fakePrint = (page) => page.evaluate(() => {
  window.__printed = [];
  window.print = () => { window.__printed.push({ sharing: document.body.classList.contains('print-sharing'), qr: document.querySelectorAll('.recipe-print-links svg.print-qr').length }); };
});

test('Save as PDF prints without this server\'s code; the original\'s stays; a plain Print afterwards has both', () =>
  withPage({}, async ({ page, stub }) => {
    stub.addRecipe(detailFromSource({ id: 'web-1', path: 'focaccia.cook', slug: 'focaccia' },
      '---\ntitle: Focaccia\nsource: https://www.example.com/recipes/focaccia\n---\nMix @flour{500%g} with @water{400%ml}.\n'));
    await install(page, { share: false });
    await open(page, '#/r/web-1', 'Focaccia');
    await fakePrint(page);
    const d = await openShare(page);
    // the source is a link: the text gives it whole
    assert.match(await d.getByRole('textbox', { name: 'Text to send' }).inputValue(), /\n\nSource: https:\/\/www\.example\.com\/recipes\/focaccia$/);
    await d.getByRole('button', { name: 'Save as PDF' }).click();
    await page.waitForFunction(() => window.__printed.length === 1);
    assert.equal(await d.count(), 0, 'the dialog closed first');
    assert.deepEqual(await page.evaluate(() => window.__printed), [{ sharing: true, qr: 2 }]);
    const links = page.locator('.recipe-print-links');
    await page.emulateMedia({ media: 'print' });
    assert.equal(await links.isVisible(), true);
    assert.equal(await links.locator('.print-link', { hasText: 'This recipe on Simmer' }).isVisible(), false, 'this server\'s code is not on the paper');
    assert.equal(await links.locator('.print-link', { hasText: 'Original recipe' }).isVisible(), true);
    assert.equal(await links.locator('.print-link', { hasText: 'Original recipe' }).locator('svg.print-qr').isVisible(), true);
    // a plain Print afterwards: as before
    await page.emulateMedia({ media: 'screen' });
    const menu = await openMore(page);
    await menu.getByRole('menuitem', { name: 'Print' }).click();
    await page.waitForFunction(() => window.__printed.length === 2);
    assert.deepEqual((await page.evaluate(() => window.__printed))[1], { sharing: false, qr: 2 });
    await page.emulateMedia({ media: 'print' });
    assert.deepEqual(await links.locator('.print-link-title').allTextContents(), ['This recipe on Simmer', 'Original recipe']);
    assert.equal(await links.locator('.print-link', { hasText: 'This recipe on Simmer' }).isVisible(), true);
    assert.equal(await links.locator('svg.print-qr').count(), 2);
  }));

test('Save as PDF of a recipe whose source is not a link prints no footer; afterprint brings it back', () =>
  withPage({}, async ({ page }) => {
    await install(page, { share: false });
    await open(page, '#/r/garlic-pasta', 'Garlic Pasta');
    await fakePrint(page);
    const d = await openShare(page);
    await d.getByRole('button', { name: 'Save as PDF' }).click();
    await page.waitForFunction(() => window.__printed.length === 1);
    assert.deepEqual(await page.evaluate(() => window.__printed), [{ sharing: true, qr: 1 }]);
    await page.emulateMedia({ media: 'print' });
    const links = page.locator('.recipe-print-links');
    assert.equal(await links.isVisible(), false);
    assert.equal(await page.locator('main h1').isVisible(), true, 'the recipe itself is printed');
    await page.evaluate(() => window.dispatchEvent(new Event('afterprint')));
    assert.equal(await page.evaluate(() => document.body.classList.contains('print-sharing')), false);
    assert.equal(await links.isVisible(), true);
  }));

const CAKE_ID = 'c0ffee00-0000-4000-8000-0000000000a1';
const CAKE = '---\ntitle: Cake\nservings: 8\n---\n\nMix @flour{2%cups}(sifted), @sugar{1%cup}, @butter{4%oz}, @milk{1%cup}, @salt{1%tsp} and @eggs{2}.\nFold in @spelt flakes{1%cup}.\n\nBake for ~{30%minutes}.\n';

test('by weight, the text carries the weights in the list and the steps; back as written, the amounts as written', () =>
  withPage({}, async ({ page, stub }) => {
    stub.addRecipe(detailFromSource({ id: CAKE_ID, path: 'cake.cook', slug: 'cake' }, CAKE));
    await install(page, { share: false });
    await open(page, '#/r/' + CAKE_ID, 'Cake');
    const sw = page.getByRole('button', { name: 'By weight', exact: true });
    await sw.click();
    await page.locator('.weights-disclaimer').waitFor();
    let d = await openShare(page);
    let text = await d.getByRole('textbox', { name: 'Text to send' }).inputValue();
    assert.match(text, /\n- ≈250 g flour \(sifted\) from 2 cups\n/);
    assert.match(text, /\n- 113 g butter from 4 oz\n/);
    assert.match(text, /\n1\. Mix ≈250 g flour, ≈200 g sugar, 113 g butter, /);
    assert.match(text, /\n2\. Bake for 30 minutes\.$/);
    assert.doesNotMatch(text, /about/, 'the estimate reads as on the page, "≈"');
    await page.keyboard.press('Escape');
    await d.waitFor({ state: 'detached' });
    // as written again
    await sw.click();
    await page.locator('.weights-disclaimer').waitFor({ state: 'detached' });
    d = await openShare(page);
    text = await d.getByRole('textbox', { name: 'Text to send' }).inputValue();
    assert.match(text, /\n- 2 cups flour \(sifted\)\n/);
    assert.match(text, /\n1\. Mix 2 cups flour, 1 cup sugar, 4 oz butter, /);
  }));

test('by weight on arrival (the choice kept), Share sends the weights at once', () =>
  withPage({}, async ({ page, stub }) => {
    stub.addRecipe(detailFromSource({ id: CAKE_ID, path: 'cake.cook', slug: 'cake' }, CAKE));
    await install(page, { share: false });
    await page.addInitScript(() => localStorage.setItem('simmer-weights', JSON.stringify({ on: true, what: 'dry' })));
    await open(page, '#/r/' + CAKE_ID, 'Cake');
    await page.locator('.weights-disclaimer').waitFor();
    const d = await openShare(page);
    assert.match(await d.getByRole('textbox', { name: 'Text to send' }).inputValue(), /\n- ≈250 g flour \(sifted\) from 2 cups\n/);
  }));

test('recipeText: a bare recipe has no empty headings and nothing absent written out', () =>
  withPage({ hash: '#/' }, async ({ page }) => {
    const out = await page.evaluate(async () => {
      const { recipeText } = await import('/assets/js/views/recipe-share.js');
      return {
        bare: recipeText({ title: 'Toast', description: null, servings: null, ingredients: [], sections: [{ name: null, items: [{ type: 'step', segments: [{ type: 'text', text: 'Toast the bread.' }] }] }] }),
        empty: recipeText({ title: 'Nothing', sections: [] }),
        // a step with only a picture token (block comment) and an empty note: no lines for them
        odd: recipeText({ title: 'Odd', author: 'Ann', source: 'https://example.org/odd', ingredients: [{ index: 0, name: 'egg', quantity: null, unit: null, note: null, modifiers: '?' }, { index: 1, name: 'egg', quantity: null, unit: null, note: null, modifiers: '&' }],
          sections: [{ name: 'Only notes', items: [{ type: 'note', text: '  ' }] }, { name: 'Cook', items: [{ type: 'step', segments: [{ type: 'ingredient', index: 0, name: 'egg', quantity: null, unit: null }, { type: 'text', text: ' in\n a pan for ' }, { type: 'timer', name: 'boil', quantity: null, unit: null }, { type: 'comment', block: true, text: 'x' }] }] }] }),
      };
    });
    assert.equal(out.bare, 'Toast\n\nMethod\n\n1. Toast the bread.');
    assert.equal(out.empty, 'Nothing');
    assert.equal(out.odd, 'Odd\n\nIngredients\n- egg – optional\n\nMethod\n\nCook\n1. egg in a pan for boil\n\nBy Ann\nSource: https://example.org/odd');
    for (const t of Object.values(out)) assert.doesNotMatch(t, /null|undefined|\n\n\n/);
  }));
