'use strict';
// Substitute an ingredient (views/recipe.js swapButton, views/recipe-ask.js openAsk with `about`):
// a quiet button at the end of each ingredient row, under the same rule as Ask, that opens Ask
// with "What can I use instead of …?" filled in, a pill naming the ingredient and chips that add
// a wish to the question. Nothing is sent until Ask is pressed.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
after(closeBrowser);

const BREAD = '#/r/bread';
const swaps = (page) => page.locator('main').getByRole('button', { name: /^Substitute / });
const askDialog = (page) => page.getByRole('dialog', { name: 'Ask about this recipe' });
const question = (d) => d.getByLabel('Your question');
const askBtn = (d) => d.getByRole('button', { name: 'Ask', exact: true });

async function ready(page) {
  await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
}

/** Tap Substitute on the row of `name` (the first such row) and return the Ask sheet. */
async function substitute(page, name) {
  await ready(page);
  await page.locator('main').getByRole('button', { name: 'Substitute ' + name, exact: true }).first().click();
  const d = askDialog(page);
  await d.waitFor();
  return d;
}

test('the Substitute button follows the Ask rule: on with Ask, off logged out, off when Ask is switched off', async () => {
  await withPage({ hash: BREAD, login: 'alice' }, async ({ page }) => {
    await ready(page);
    assert.deepEqual(await swaps(page).evaluateAll((bs) => bs.map((b) => b.getAttribute('aria-label'))),
      ['Substitute flour', 'Substitute water', 'Substitute yeast', 'Substitute salt', 'Substitute flour']);
    // one per shown row, at its end, outside the checkbox label
    assert.equal(await page.locator('main li.ingredient.has-action').count(), 5);
    assert.equal(await page.locator('main li.ingredient > label .ing-swap').count(), 0);
    assert.equal(await page.locator('main li.ingredient > .ing-swap:last-child').count(), 5);
    // the gate goes away (logging out): the page is shown again without them
    await page.getByRole('button', { name: /^Menu, logged in as / }).click();
    await page.getByRole('menuitem', { name: 'Log out' }).click();
    await page.locator('main .ing-swap').first().waitFor({ state: 'detached' });
    assert.equal(await page.getByRole('button', { name: 'Ask', exact: true }).count(), 0);
  });
  await withPage({ hash: BREAD }, async ({ page }) => {
    await ready(page);
    assert.equal(await swaps(page).count(), 0, 'logged out: no Ask, no Substitute');
  });
  await withPage({ hash: BREAD, login: 'alice', stub: { ai: { ask: false } } }, async ({ page }) => {
    await ready(page);
    assert.equal(await page.getByRole('button', { name: 'Ask', exact: true }).count(), 0);
    assert.equal(await swaps(page).count(), 0, 'Ask switched off: no Substitute');
  });
});

test('Substitute opens Ask with the pill and the question filled in, and sends nothing', () =>
  withPage({ hash: BREAD, login: 'alice' }, async ({ page, stub }) => {
    const d = await substitute(page, 'water');
    const want = 'What can I use instead of 350 ml water here?';
    assert.equal(await question(d).inputValue(), want);
    // focus in the question box, the caret at its end
    assert.deepEqual(await page.evaluate(() => [document.activeElement.name, document.activeElement.selectionStart, document.activeElement.value.length]),
      ['question', want.length, want.length]);
    const pill = d.locator('.ask-pill');
    assert.equal(await pill.textContent(), 'Substitute: water');
    assert.equal(await pill.locator('svg[data-icon="swap"]').count(), 1);
    assert.deepEqual(await d.getByRole('group', { name: 'Add to the question' }).getByRole('button').allTextContents(),
      ['I have none', 'Dairy free', 'Vegan', 'Lower fat', 'Gluten free', 'Use what I have']);
    // the pill and chips are in the draft area, not in the conversation; the note is untouched
    assert.equal(await d.locator('.chat .ask-pill, .chat .ask-chip').count(), 0);
    assert.match(await d.locator('.ask-note').textContent(), /AI answer, check it/);
    assert.equal(stub.log.filter((r) => r.path.endsWith('/ask')).length, 0, 'nothing sent on opening');
    await page.keyboard.press('Escape');
    await d.waitFor({ state: 'detached' });
    assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Substitute water', 'focus returns to the button');
  }));

test('a question without an amount, and a reference by its recipe title', () =>
  withPage({ hash: BREAD, login: 'alice' }, async ({ page }) => {
    await ready(page);
    const qs = await page.evaluate(async () => {
      const m = await import('/assets/js/views/recipe-ask.js');
      return [
        m.swapQuestion({ name: 'buttermilk', quantity: '240', unit: 'ml' }),
        m.swapQuestion({ name: 'buttermilk' }),
        m.swapQuestion({ name: './danish-dough', reference: { id: 'x', title: 'Danish dough', path: 'danish-dough.cook' } }),
        m.swapName({ name: '' }),
      ];
    });
    assert.deepEqual(qs, ['What can I use instead of 240 ml buttermilk here?', 'What can I use instead of buttermilk here?',
      'What can I use instead of Danish dough here?', '']);
  }));

test('a chip adds its phrase; "Use what I have" leaves the caret after "I have: "; Ask sends the question', () =>
  withPage({ hash: BREAD, login: 'alice' }, async ({ page, stub }) => {
    const d = await substitute(page, 'yeast');
    await d.getByRole('button', { name: 'Dairy free', exact: true }).click();
    assert.equal(await question(d).inputValue(), 'What can I use instead of 7 g yeast here? It must be dairy free.');
    // the same chip twice does not repeat itself
    await d.getByRole('button', { name: 'Dairy free', exact: true }).click();
    assert.equal(await question(d).inputValue(), 'What can I use instead of 7 g yeast here? It must be dairy free.');
    await d.getByRole('button', { name: 'Use what I have', exact: true }).click();
    const v = 'What can I use instead of 7 g yeast here? It must be dairy free. I have: ';
    assert.equal(await question(d).inputValue(), v);
    assert.deepEqual(await page.evaluate(() => [document.activeElement.name, document.activeElement.selectionStart]), ['question', v.length]);
    await page.keyboard.type('baking soda');
    await askBtn(d).click();
    await d.locator('.bubble.assistant:not(.is-pending)').waitFor();
    const [req] = await waitForRequests(stub, 'POST', /\/ask$/);
    assert.deepEqual(req.body, { question: v + 'baking soda', history: [] });
    // once asked, the pill and chips go; the answer keeps "Make this a variation"
    assert.equal(await d.locator('.ask-pill').count(), 0);
    assert.equal(await d.locator('.ask-chip').count(), 0);
    assert.equal(await d.getByRole('button', { name: 'Make this a variation' }).count(), 1);
  }));

test('clearing the pill empties the question and drops the chips', () =>
  withPage({ hash: BREAD, login: 'alice' }, async ({ page }) => {
    const d = await substitute(page, 'salt');
    await d.getByRole('button', { name: 'Clear the question about salt' }).click();
    assert.equal(await question(d).inputValue(), '');
    assert.equal(await d.locator('.ask-pill').count(), 0);
    assert.equal(await d.locator('.ask-chip').count(), 0);
    assert.equal(await page.evaluate(() => document.activeElement.name), 'question');
    // the normal Ask panel: its empty state and the box are there
    assert.equal(await d.locator('.ask-empty').isVisible(), true);
  }));

test('a conversation already open is kept; the substitute question is the next draft', () =>
  withPage({ hash: BREAD, login: 'alice' }, async ({ page, stub }) => {
    await ready(page);
    await page.getByRole('button', { name: 'Ask', exact: true }).click();
    let d = askDialog(page);
    await question(d).fill('Can I use spelt?');
    await askBtn(d).click();
    await d.locator('.bubble.assistant:not(.is-pending)').waitFor();
    await page.keyboard.press('Escape');
    await d.waitFor({ state: 'detached' });
    d = await substitute(page, 'flour');
    assert.equal(await d.locator('.bubble').count(), 2, 'the earlier question and answer are still there');
    assert.equal(await question(d).inputValue(), 'What can I use instead of 500 g flour here?');
    await askBtn(d).click();
    await d.locator('.bubble.assistant:not(.is-pending)').nth(1).waitFor();
    const asks = stub.log.filter((r) => r.path.endsWith('/ask'));
    assert.equal(asks.length, 2);
    assert.equal(asks[1].body.question, 'What can I use instead of 500 g flour here?');
    assert.deepEqual(asks[1].body.history.map((h) => h.content), ['Can I use spelt?', stub.askAnswer]);
    // opened plainly again: no pill, and the box is empty after the answer
    await page.keyboard.press('Escape');
    await d.waitFor({ state: 'detached' });
    await page.getByRole('button', { name: 'Ask', exact: true }).click();
    d = askDialog(page);
    await d.waitFor();
    assert.equal(await d.locator('.ask-pill').count(), 0);
    assert.equal(await question(d).inputValue(), '');
  }));

test('in the checklist a tap on Substitute does not tick the box; Tab reaches it after its row', () =>
  withPage({ hash: BREAD, login: 'alice' }, async ({ page }) => {
    await ready(page);
    const row = page.locator('main li.ingredient').nth(1);
    const box = row.getByRole('checkbox');
    const d = await substitute(page, 'water');
    assert.equal(await box.isChecked(), false);
    await page.keyboard.press('Escape');
    await d.waitFor({ state: 'detached' });
    // the row aligns: the button's top is the label's top, inside the row
    const [lb, bb] = await Promise.all([row.locator('label').boundingBox(), row.locator('.ing-swap').boundingBox()]);
    assert.ok(Math.abs(lb.y - bb.y) <= 1, `button top ${bb.y} vs label top ${lb.y}`);
    assert.ok(bb.width >= 44 && bb.height >= 44, 'a 44px target');
    assert.ok(bb.x >= lb.x + lb.width - 1, 'after the label');
    // keyboard: checkbox, then its Substitute button, then the next row's checkbox
    await box.focus();
    await page.keyboard.press('Tab');
    assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Substitute water');
    await page.keyboard.press('Tab');
    assert.equal(await page.evaluate(() => document.activeElement.closest('li').dataset.index), await page.locator('main li.ingredient').nth(2).getAttribute('data-index'));
    // a tap on the label still ticks it
    await row.locator('label').click();
    assert.equal(await box.isChecked(), true);
  }));

test('with a mouse the button shows on the row hover or focus; on touch it is faintly there; never in print', () =>
  withPage({ hash: BREAD, login: 'alice' }, async ({ page }) => {
    await ready(page);
    const row = page.locator('main li.ingredient').first();
    const btn = row.locator('.ing-swap');
    const opacity = () => btn.evaluate((b) => Number(getComputedStyle(b).opacity));
    // the transition is short; wait for it to settle
    const settle = async (want) => { for (let i = 0; i < 40 && (await opacity()) !== want; i++) await page.waitForTimeout(25); return opacity(); };
    await page.mouse.move(0, 0);
    assert.equal(await settle(0), 0, 'hidden at rest with a fine pointer');
    await row.locator('label').hover();
    assert.equal(await settle(0.6), 0.6, 'faint on the row hover');
    await page.mouse.move(0, 0);
    await btn.focus();
    assert.equal(await settle(1), 1, 'full on focus');
    await page.emulateMedia({ media: 'print' });
    assert.equal(await btn.evaluate((b) => getComputedStyle(b).display), 'none');
    await page.emulateMedia({ media: 'screen' });
  }));

test('on a touch screen the button is faintly visible at rest', () =>
  withPage({ hash: BREAD, login: 'alice', viewport: { width: 390, height: 800 }, context: { hasTouch: true, isMobile: true } }, async ({ page }) => {
    await ready(page);
    const btn = page.locator('main .ing-swap').first();
    assert.equal(await page.evaluate(() => matchMedia('(hover: hover) and (pointer: fine)').matches), false);
    assert.equal(await btn.evaluate((b) => Number(getComputedStyle(b).opacity)), 0.6);
  }));

test('cook mode has no Substitute buttons', () =>
  withPage({ hash: '#/r/bread/cook', login: 'alice' }, async ({ page }) => {
    await page.locator('.cook').waitFor();
    await page.locator('.ingredients').first().waitFor({ state: 'attached' });
    assert.equal(await page.locator('.ing-swap').count(), 0);
  }));
