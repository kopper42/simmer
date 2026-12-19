'use strict';
// Cook mode (#/r/:id/cook, views/cook-mode.js):
// what the view must do.
//
// Garlic Pasta (stub fixture): section "Sauce" with step 1 (olive oil, garlic, a 2 minute timer)
// and the note "Don't burn the garlic.", then section "Pasta" with step 2 (spaghetti, salt, a
// 10 minute "boil" timer).
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { DUMP, detailFromSource } = require('./lib/stub-server.cjs');
after(closeBrowser);

const PASTA = DUMP.detail_pasta.id;
const COOK = '#/r/garlic-pasta/cook';
const stepText = (page) => page.locator('.cook-text').textContent();
const counter = (page) => page.locator('.cook-count').textContent();
const onRecipePage = (page) => page.waitForFunction(() => document.documentElement.dataset.route === 'recipe' && !document.querySelector('.cook'));
const ready = (page) => page.waitForFunction(() => document.documentElement.dataset.ready === 'true');

async function open(page, hash = COOK) {
  await page.locator('.cook-text, .cook-done, .empty-state, .banner').first().waitFor();
  return hash;
}

/** A recipe with five steps over three sections, a leading note and a note between steps. */
function ragu() {
  return detailFromSource({ id: 'ragu-1', path: 'ragu.cook', slug: 'ragu' }, [
    '---', 'title: Weeknight Ragu', '---',
    '> Read it all first.',
    '== Prep ==', 'Chop @onion{1} and @carrot{2}.', '', '> Same size pieces cook evenly.', '',
    '== Sauce ==', 'Warm @olive oil{3%tbsp} in a #pot{}. Soften for ~{8%minutes}.', '',
    'Add @beef{500%g} and brown it.', '',
    'Stir in @tomatoes{800%g}. Simmer for ~simmer{45%minutes}.', '',
    '== Serve ==', 'Toss with @pasta{400%g}.', ''].join('\n'));
}

/** Install a fake navigator.wakeLock that records requests and releases. */
async function stubWakeLock(page) {
  await page.addInitScript(() => {
    const wl = { requests: [], releases: 0, sentinels: [] };
    window.__wl = wl;
    const make = () => {
      const ls = [];
      const s = {
        type: 'screen', released: false,
        addEventListener: (t, f) => { if (t === 'release') ls.push(f); },
        release: async () => { if (s.released) return; s.released = true; wl.releases += 1; ls.forEach((f) => f()); },
        systemRelease: () => { s.released = true; ls.forEach((f) => f()); },
      };
      return s;
    };
    Object.defineProperty(navigator, 'wakeLock', {
      configurable: true,
      value: { request: async (type) => { wl.requests.push(type); const s = make(); wl.sentinels.push(s); return s; } },
    });
  });
  await page.reload();
  await ready(page);
}

/** A horizontal swipe on the step area, as touch pointer events. */
async function swipe(page, dx) {
  await page.locator('.cook-stage').evaluate((stage, d) => {
    const r = stage.getBoundingClientRect();
    const x = r.left + r.width / 2, y = r.top + r.height / 2;
    const ev = (type, cx) => new PointerEvent(type, { bubbles: true, cancelable: true, pointerId: 7, pointerType: 'touch', isPrimary: true, clientX: cx, clientY: y });
    stage.dispatchEvent(ev('pointerdown', x - d / 2));
    stage.dispatchEvent(ev('pointermove', x));
    stage.dispatchEvent(ev('pointerup', x + d / 2));
  }, dx);
}

test('cook mode: the ingredients used in the step, with amounts, under it', () =>
  withPage({ hash: COOK }, async ({ page }) => {
    await open(page);
    const list = page.getByRole('region', { name: 'For this step' });
    assert.deepEqual((await list.locator('li.ingredient').allTextContents()).map((t) => t.replace(/\s+/g, ' ').trim()),
      ['2 tbsp olive oil', '3 cloves garlic (minced)']);
    await page.getByRole('button', { name: 'Next' }).click();
    assert.deepEqual((await list.locator('li.ingredient').allTextContents()).map((t) => t.replace(/\s+/g, ' ').trim()),
      ['200 g spaghetti', '1 tsp salt']);
    assert.equal(await list.locator('.qty').first().textContent(), '200 g ');
  }));

test('cook mode: Next and Previous by button, keys and swipe', () =>
  withPage({ hash: COOK }, async ({ page, stub }) => {
    stub.addRecipe(ragu());
    await page.evaluate(() => { location.hash = '#/r/ragu/cook'; });
    await page.getByRole('heading', { level: 1, name: 'Weeknight Ragu' }).waitFor();
    assert.equal(await counter(page), 'Step 1 of 5');
    // buttons
    await page.getByRole('button', { name: 'Next' }).click();
    assert.equal(await counter(page), 'Step 2 of 5');
    assert.equal(await page.locator('.cook-section').textContent(), 'Sauce');
    await page.getByRole('button', { name: 'Previous' }).click();
    assert.equal(await counter(page), 'Step 1 of 5');
    // keys
    await page.locator('h1').focus();
    await page.keyboard.press('ArrowRight');
    assert.equal(await counter(page), 'Step 2 of 5');
    await page.keyboard.press('PageDown');
    assert.equal(await counter(page), 'Step 3 of 5');
    await page.keyboard.press('Space');
    assert.equal(await counter(page), 'Step 4 of 5');
    await page.keyboard.press('ArrowLeft');
    assert.equal(await counter(page), 'Step 3 of 5');
    await page.keyboard.press('PageUp');
    assert.equal(await counter(page), 'Step 2 of 5');
    // Space on a focused button presses that button, it does not also turn the page
    await page.getByRole('button', { name: 'Previous' }).focus();
    await page.keyboard.press('Space');
    assert.equal(await counter(page), 'Step 1 of 5');
    // swipe: left is next, right is previous; a short or vertical drag does nothing
    await swipe(page, -160);
    assert.equal(await counter(page), 'Step 2 of 5');
    await swipe(page, -160);
    assert.equal(await counter(page), 'Step 3 of 5');
    await swipe(page, 160);
    assert.equal(await counter(page), 'Step 2 of 5');
    await swipe(page, 20);
    assert.equal(await counter(page), 'Step 2 of 5');
    const bar = page.getByRole('progressbar', { name: 'Progress' });
    assert.equal(await bar.getAttribute('aria-valuenow'), '2');
    assert.equal(await bar.getAttribute('aria-valuetext'), 'Step 2 of 5');
  }));

test('cook mode: notes are shown with the step they follow', () =>
  withPage({ hash: COOK }, async ({ page, stub }) => {
    // garlic pasta: the note follows step 1
    await open(page);
    assert.deepEqual(await page.getByRole('note').allTextContents(), ["Don't burn the garlic."]);
    await page.getByRole('button', { name: 'Next' }).click();
    assert.equal(await page.getByRole('note').count(), 0);
    // a note before the first step goes with the first step
    stub.addRecipe(ragu());
    await page.evaluate(() => { location.hash = '#/r/ragu/cook'; });
    await page.getByRole('heading', { level: 1, name: 'Weeknight Ragu' }).waitFor();
    assert.deepEqual(await page.getByRole('note').allTextContents(), ['Read it all first.', 'Same size pieces cook evenly.']);
    await page.getByRole('button', { name: 'Next' }).click();
    assert.equal(await page.getByRole('note').count(), 0);
  }));

test('cook mode: the ingredient sheet is a checklist that shares its ticks with the recipe page', () =>
  withPage({ hash: COOK, viewport: { width: 360, height: 740 } }, async ({ page }) => {
    await open(page);
    await page.getByRole('button', { name: 'Ingredients' }).click();
    const sheet = page.getByRole('dialog', { name: 'Ingredients' });
    await sheet.waitFor();
    assert.equal(await sheet.getByRole('checkbox').count(), 4);
    await sheet.getByRole('checkbox', { name: /garlic/ }).check();
    assert.equal(await page.evaluate((id) => sessionStorage.getItem('simmer-ticks:' + id), PASTA), '["1"]');
    // keys do not turn the page behind the sheet
    await page.keyboard.press('ArrowRight');
    assert.equal(await counter(page), 'Step 1 of 2');
    await page.keyboard.press('Escape');
    await sheet.waitFor({ state: 'detached' });
    // the recipe page shows the same tick, and a tick made there shows in cook mode
    await page.getByRole('link', { name: 'Exit' }).click();
    await onRecipePage(page);
    assert.ok(await page.getByRole('checkbox', { name: /garlic/ }).isChecked());
    await page.getByRole('checkbox', { name: /spaghetti/ }).check();
    await page.evaluate(() => { location.hash = '#/r/garlic-pasta/cook'; });
    await page.locator('.cook-text').waitFor();
    await page.getByRole('button', { name: 'Ingredients' }).click();
    assert.ok(await sheet.getByRole('checkbox', { name: /spaghetti/ }).isChecked());
    assert.ok(await sheet.getByRole('checkbox', { name: /garlic/ }).isChecked());
    assert.equal(await sheet.getByRole('checkbox', { name: /olive oil/ }).isChecked(), false);
    // cookware is listed too
    assert.ok((await sheet.textContent()).includes('large pan'));
  }));

test('cook mode: a timer chip in the step starts a timer in the dock, which stays usable', () =>
  withPage({ hash: COOK, viewport: { width: 360, height: 740 } }, async ({ page }) => {
    await open(page);
    await page.locator('.cook-text').getByRole('button', { name: 'Start timer: 2 minutes' }).click();
    const item = page.locator('#timer-dock .timer-item');
    await item.waitFor();
    assert.match(await item.textContent(), /Step 1/);
    assert.match(await item.textContent(), /Garlic Pasta/);
    assert.match(await page.locator('.cook-text .chip-timer').getAttribute('aria-label'), /^Running: /);
    // the dock is not hidden by the screen and Previous/Next move up above it
    const dock = await page.locator('#timer-dock').boundingBox();
    const next = await page.getByRole('button', { name: 'Next' }).boundingBox();
    assert.ok(dock && dock.height > 0, 'the dock is visible');
    assert.ok(next.y + next.height <= dock.y + 1, 'Next sits above the dock');
    // the dock's controls work in cook mode
    await page.getByRole('button', { name: 'Pause: Step 1' }).click();
    await page.locator('#timer-dock .timer-item.is-paused').waitFor();
    // the timer keeps running while the cook moves on
    await page.getByRole('button', { name: 'Next' }).click();
    assert.equal(await item.count(), 1);
    await page.locator('.cook-text').getByRole('button', { name: /boil · 10 minutes/ }).click();
    await page.waitForFunction(() => document.querySelectorAll('#timer-dock .timer-item').length === 2);
  }));

test('cook mode: "Start a timer" in the bar opens the dialog; the step stays put while it is open; the timer shows in the dock', () =>
  withPage({ hash: COOK, clock: true }, async ({ page }) => {
    await open(page);
    const btn = page.locator('.cook-top').getByRole('button', { name: 'Start a timer' });
    await btn.click();
    const d = page.getByRole('dialog', { name: 'Start a timer' });
    await d.waitFor();
    // cook mode's keys are left to the dialog: neither the arrows nor Space turn the step
    await page.keyboard.press('ArrowRight');
    await d.getByRole('button', { name: '1 min', exact: true }).focus();
    await page.keyboard.press('ArrowRight');
    await page.keyboard.press('PageDown');
    assert.equal(await counter(page), 'Step 1 of 2');
    await d.getByRole('button', { name: 'Cancel' }).focus();
    await page.keyboard.press('Space');
    await d.waitFor({ state: 'detached' });
    assert.equal(await counter(page), 'Step 1 of 2', 'Space pressed Cancel and nothing else');
    assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Start a timer', 'the focus is back on the button');
    // Space on the bar's button opens the dialog, not the next step
    await page.keyboard.press('Space');
    await d.waitFor();
    assert.equal(await counter(page), 'Step 1 of 2');
    await d.getByLabel('Minutes').fill('4');
    await d.getByLabel('Name').fill('Garlic bread');
    await page.keyboard.press('Enter');
    await d.waitFor({ state: 'detached' });
    const item = page.locator('#timer-dock .timer-item');
    assert.equal(await item.count(), 1);
    assert.equal((await item.locator('.timer-label').textContent()).trim(), 'Garlic bread');
    assert.equal(await item.locator('.timer-clock').textContent(), '4:00');
    assert.equal(await counter(page), 'Step 1 of 2');
    // the keys work again once it is closed
    await page.locator('h1').focus();
    await page.keyboard.press('ArrowRight');
    assert.equal(await counter(page), 'Step 2 of 2');
  }));

test('cook mode: under 400px "Ingredients" is an icon that keeps its name; the bar fits', () =>
  withPage({ hash: COOK, viewport: { width: 360, height: 740 }, context: { hasTouch: true } }, async ({ page }) => {
    await open(page);
    const ings = page.getByRole('button', { name: 'Ingredients' });
    assert.equal(await ings.count(), 1);
    assert.equal(await ings.getAttribute('title'), 'Ingredients');
    assert.equal(await ings.locator('span').isVisible(), false, 'no text label under 400px');
    for (const sel of ['.cook-timer-btn', '.cook-ings-btn']) {
      const box = await page.locator(sel).boundingBox();
      assert.ok(box.width >= 44 && box.height >= 44 && box.x + box.width <= 360, `${sel} is a 44px target on screen: ${JSON.stringify(box)}`);
    }
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth));
    await ings.click();
    await page.getByRole('dialog', { name: 'Ingredients' }).waitFor();
    // wider, the label is back
    await page.keyboard.press('Escape');
    await page.setViewportSize({ width: 800, height: 740 });
    assert.equal(await ings.locator('span').isVisible(), true);
  }));

test('cook mode: "Start a timer" is there also when the recipe has no ingredients button', () =>
  withPage({ hash: COOK }, async ({ page, stub }) => {
    stub.addRecipe(detailFromSource({ id: 'plain-1', path: 'plain.cook', slug: 'plain' }, '---\ntitle: Plain\n---\n\nWait a while.\n'));
    await page.evaluate(() => { location.hash = '#/r/plain/cook'; });
    await page.locator('.cook-text').waitFor();
    assert.equal(await page.locator('.cook-ings-btn').count(), 0);
    assert.equal(await page.locator('.cook-top').getByRole('button', { name: 'Start a timer' }).count(), 1);
  }));

test('cook mode: a reload keeps the step', () =>
  withPage({ hash: COOK }, async ({ page }) => {
    await open(page);
    await page.getByRole('button', { name: 'Next' }).click();
    assert.equal(await counter(page), 'Step 2 of 2');
    assert.equal(await page.evaluate((id) => sessionStorage.getItem('simmer-cook-step:' + id), PASTA), '1');
    await page.reload();
    await ready(page);
    await page.locator('.cook-text').waitFor();
    assert.equal(await counter(page), 'Step 2 of 2');
    assert.match(await stepText(page), /^Boil 200 g spaghetti/);
  }));

test('cook mode: a Done screen after the last step', () =>
  withPage({ hash: COOK }, async ({ page }) => {
    await open(page);
    await page.getByRole('button', { name: 'Next' }).click();
    const finish = page.getByRole('button', { name: 'Finish' });
    await finish.click();
    await page.getByRole('heading', { level: 2, name: 'Done' }).waitFor();
    assert.equal(await counter(page), 'All 2 steps done');
    assert.equal(await page.getByRole('progressbar', { name: 'Progress' }).getAttribute('aria-valuenow'), '2');
    assert.equal(await page.getByRole('button', { name: /^(Next|Finish)$/ }).count(), 0);
    // focus went somewhere sensible, not to the body
    assert.equal(await page.evaluate(() => document.activeElement.textContent), 'Done');
    await page.keyboard.press('ArrowRight');
    await page.getByRole('heading', { level: 2, name: 'Done' }).waitFor();
    // a reload stays on Done
    await page.reload();
    await ready(page);
    await page.getByRole('heading', { level: 2, name: 'Done' }).waitFor();
    // back one step, then Done again and start over
    await page.getByRole('button', { name: 'Previous' }).click();
    assert.equal(await counter(page), 'Step 2 of 2');
    await page.getByRole('button', { name: 'Finish' }).click();
    await page.getByRole('button', { name: 'Start again' }).click();
    assert.equal(await counter(page), 'Step 1 of 2');
    // leaving from Done forgets the step, so the next visit starts at step 1
    await page.getByRole('button', { name: 'Next' }).click();
    await page.getByRole('button', { name: 'Finish' }).click();
    await page.getByRole('link', { name: 'Back to the recipe' }).click();
    await onRecipePage(page);
    assert.equal(await page.evaluate((id) => sessionStorage.getItem('simmer-cook-step:' + id), PASTA), null);
  }));

test('cook mode: the screen stays on (wake lock requested, re-acquired, released)', () =>
  withPage({ hash: COOK }, async ({ page }) => {
    await stubWakeLock(page);
    await open(page);
    const indicator = page.getByText('Screen stays on');
    await indicator.waitFor();
    assert.deepEqual(await page.evaluate(() => window.__wl.requests), ['screen']);
    // the browser drops the lock when the tab is hidden: the indicator goes; visible again re-acquires
    await page.evaluate(() => window.__wl.sentinels[0].systemRelease());
    await indicator.waitFor({ state: 'hidden' });
    await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
    await indicator.waitFor();
    assert.equal(await page.evaluate(() => window.__wl.requests.length), 2);
    // moving between steps does not ask again
    await page.getByRole('button', { name: 'Next' }).click();
    assert.equal(await page.evaluate(() => window.__wl.requests.length), 2);
    // leaving releases it; the recipe page then asks for its own ("Keep screen on" is on by
    // default), and visibility changes afterwards ask for nothing more
    await page.getByRole('link', { name: 'Exit' }).click();
    await onRecipePage(page);
    assert.equal(await page.evaluate(() => window.__wl.releases), 1);
    await page.waitForFunction(() => window.__wl.requests.length === 3);
    await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
    assert.equal(await page.evaluate(() => window.__wl.requests.length), 3);
  }));

test('cook mode: without the Wake Lock API, or when it is refused, nothing breaks and nothing claims the screen stays on', () =>
  withPage({ hash: COOK }, async ({ page }) => {
    await page.addInitScript(() => { delete Navigator.prototype.wakeLock; delete navigator.wakeLock; });
    await page.reload();
    await ready(page);
    await open(page);
    assert.equal(await page.evaluate(() => 'wakeLock' in navigator), false);
    await page.getByRole('button', { name: 'Next' }).click();
    assert.equal(await page.getByText('Screen stays on').isVisible(), false);
    // refused (for example by a permissions policy)
    await page.addInitScript(() => {
      window.__asked = 0;
      Object.defineProperty(navigator, 'wakeLock', { configurable: true, value: { request: () => { window.__asked += 1; return Promise.reject(new DOMException('no', 'NotAllowedError')); } } });
    });
    await page.reload();
    await ready(page);
    await open(page);
    await page.waitForFunction(() => window.__asked === 1);
    assert.equal(await page.getByText('Screen stays on').isVisible(), false);
  }));


test('cook mode of a temporary variation (#/r/:id/once/:key/cook): the stored draft, rendered by the preview; Done leads back to it; the original stays untouched', () =>
  withPage({ hash: '#/', login: 'alice' }, async ({ page, stub }) => {
    const key = 'cookmodetest1';
    await page.evaluate(([k, id]) => localStorage.setItem('simmer-once', JSON.stringify([{ key: k, recipeId: id, recipeTitle: 'Garlic Pasta', revision: null, instruction: 'Less garlic.',
      draft: { title: 'Mild Garlic Pasta', servings: 2, tags: [], categories: [], body: 'Warm @olive oil{2%tbsp} with @garlic{1%clove} for ~{2%minutes}.\n\nBoil @spaghetti{200%g}.\n', adapted_from: id },
      warnings: [], method: 'ai', model: 'stub-model', made: Date.now(), owner: 'alice' }])), [key, PASTA]);
    // a temporary variation is cooked as written, whatever the recipe page shows
    await page.evaluate(() => localStorage.setItem('simmer-weights', JSON.stringify({ on: true, what: 'all' })));
    await page.goto(`/#/r/${PASTA}/once/${key}/cook`);
    await open(page);
    assert.equal(await page.locator('.cook-recipe').textContent(), 'Mild Garlic Pasta');
    assert.equal(await page.title(), 'Cook: Mild Garlic Pasta · Simmer');
    assert.match(await stepText(page), /Warm 2 tbsp olive oil with 1 clove garlic/);
    assert.equal(stub.log.filter((r) => r.method === 'GET' && r.path === '/api/recipes/' + PASTA).length, 0, 'the original is not read');
    assert.ok(stub.log.some((r) => r.method === 'POST' && r.path === '/api/recipes/preview'));
    assert.equal(stub.log.filter((r) => r.method === 'POST' && /\/scale$/.test(r.path)).length, 0, 'no conversion by weight');
    await page.keyboard.press('ArrowRight');
    assert.equal(await counter(page), 'Step 2 of 2');
    await page.getByRole('button', { name: 'Finish' }).click();
    await page.getByRole('heading', { name: 'Done' }).waitFor();
    await page.getByRole('link', { name: 'Back to the recipe' }).click();
    await page.getByRole('heading', { name: 'Mild Garlic Pasta', level: 1 }).waitFor();
    assert.equal(new URL(page.url()).hash, `#/r/${PASTA}/once/${key}`);
    // the step was cleared on the way out; the original's cook mode starts at its first step
    assert.equal(await page.evaluate((k) => sessionStorage.getItem('simmer-cook-step:once-' + k), key), null);
    await page.goto(COOK);
    await open(page);
    assert.equal(await counter(page), 'Step 1 of 2');
  }));

// ---- amounts by weight: cook mode follows the recipe page's "By weight" toggle ----

const CAKE_ID = 'cake-1';
const CAKE_COOK = '#/r/' + CAKE_ID + '/cook';
const CAKE = '---\ntitle: Cake\nservings: 8\n---\n\nMix @flour{2%cups}(sifted), @butter{4%oz} and @milk{1%cup}.\n\nFold in @spelt flakes{1%cup} and @salt{1%tsp}.\n';
const scaleReqs = (stub) => stub.log.filter((r) => r.method === 'POST' && /\/scale$/.test(r.path));
const stepIngs = async (page) => (await page.getByRole('region', { name: 'For this step' }).locator('li.ingredient').allTextContents()).map((t) => t.replace(/\s+/g, ' ').trim());

/** Add the cake, keep the weights choice `pref` (null: never chosen) and open the cake's cook mode. */
async function cookCake(page, stub, pref, source = CAKE) {
  stub.addRecipe(detailFromSource({ id: CAKE_ID, path: 'cake.cook', slug: 'cake' }, source));
  await page.evaluate((v) => { if (v) localStorage.setItem('simmer-weights', JSON.stringify(v)); else localStorage.removeItem('simmer-weights'); }, pref);
  await page.evaluate((h) => { location.hash = h; }, CAKE_COOK);
  await page.locator('.cook-text').waitFor();
}

test('cook mode by weight: the step text and the step\'s ingredients show the weights the recipe page shows; the steps stay the same', () =>
  withPage({ hash: '#/' }, async ({ page, stub }) => {
    await cookCake(page, stub, { on: true, what: 'dry' });
    assert.deepEqual(scaleReqs(stub).map((r) => r.body), [{ mode: 'linear', weights: 'dry' }], 'the recipe as it is, no target');
    // (an estimate may carry render.js's mark before its amount)
    assert.match(await stepText(page), /^Mix \D*250 g flour, 113 g butter and 235 ml milk\.$/);
    const ings = await stepIngs(page);
    assert.match(ings[0], /250 g flour/);
    assert.match(ings[2], /235 ml milk/);
    assert.equal(await page.locator('.cook-ings-by').textContent(), 'by weight');
    assert.equal(await counter(page), 'Step 1 of 2');
    // the whole list says so too
    await page.getByRole('button', { name: 'Ingredients' }).click();
    const sheet = page.getByRole('dialog', { name: 'Ingredients' });
    assert.equal(await sheet.locator('.cook-sheet-by').textContent(), 'Amounts by weight, as on the recipe page.');
    assert.match(await sheet.locator('li.ingredient').first().textContent(), /250 g/);
    await page.keyboard.press('Escape');
    await sheet.waitFor({ state: 'detached' });
    // step 2: an ingredient without a density and a small amount stay as written
    await page.getByRole('button', { name: 'Next' }).click();
    assert.equal(await stepText(page), 'Fold in 1 cup spelt flakes and 1 tsp salt.');
    // a reload keeps the step and the weights
    await page.reload();
    await ready(page);
    await page.locator('.cook-text').waitFor();
    assert.equal(await counter(page), 'Step 2 of 2');
    await page.getByRole('button', { name: 'Previous' }).click();
    assert.match(await stepText(page), /250 g flour/);
    // everything: liquids weighed too
    await page.evaluate(() => localStorage.setItem('simmer-weights', JSON.stringify({ on: true, what: 'all' })));
    await page.reload();
    await ready(page);
    await page.locator('.cook-text').waitFor();
    assert.deepEqual(scaleReqs(stub).at(-1).body, { mode: 'linear', weights: 'all' });
    assert.match(await stepText(page), /245 g milk/);
  }));

test('cook mode by weight: a failed conversion opens the recipe as written and says so once, without covering anything', () =>
  withPage({ hash: '#/', allowHttp: ['500'] }, async ({ page, stub }) => {
    await page.route('**/api/recipes/*/scale', (route) => route.fulfill({ status: 500, contentType: 'application/json', body: JSON.stringify({ error: { code: 'internal', message: 'boom' } }) }));
    await cookCake(page, stub, { on: true, what: 'dry' });
    assert.equal(await stepText(page), 'Mix 2 cups flour, 4 oz butter and 1 cup milk.');
    assert.equal(await counter(page), 'Step 1 of 2');
    assert.equal(await page.locator('.cook-ings-by').count(), 0);
    const note = page.getByRole('status').filter({ hasText: 'by weight' });
    assert.equal(await note.textContent(), 'The amounts by weight could not be worked out, so they are as written.');
    await page.getByRole('button', { name: 'Next' }).click();
    assert.equal(await counter(page), 'Step 2 of 2');
    assert.equal(await page.locator('.cook-weight-note').count(), 0, 'said once: gone at the next step');
    await page.getByRole('button', { name: 'Previous' }).click();
    assert.equal(await page.locator('.cook-weight-note').count(), 0);
  }));

test('cook mode by weight: a visitor who left while the conversion was out gets nothing painted', () =>
  withPage({ hash: '#/' }, async ({ page, stub }) => {
    stub.addRecipe(detailFromSource({ id: CAKE_ID, path: 'cake.cook', slug: 'cake' }, CAKE));
    await page.evaluate(() => localStorage.setItem('simmer-weights', JSON.stringify({ on: true, what: 'dry' })));
    const release = stub.holdScale();
    await page.evaluate((h) => { location.hash = h; }, CAKE_COOK);
    await waitForRequests(stub, 'POST', '/api/recipes/' + CAKE_ID + '/scale');
    await page.evaluate(() => { location.hash = '#/'; });
    await page.waitForFunction(() => document.documentElement.dataset.route === 'home');
    release();
    await page.waitForTimeout(200);
    assert.equal(await page.locator('.cook').count(), 0);
    assert.equal(await page.locator('.cook-weight-note').count(), 0);
  }));

test('cook mode as written when the page shows the recipe as written, or the recipe has nothing to weigh', async () => {
  for (const pref of [null, { on: false, what: 'all' }]) {
    await withPage({ hash: '#/' }, async ({ page, stub }) => {
      await cookCake(page, stub, pref);
      assert.equal(await stepText(page), 'Mix 2 cups flour, 4 oz butter and 1 cup milk.', JSON.stringify(pref));
      assert.equal(scaleReqs(stub).length, 0);
      assert.equal(await page.locator('.cook-ings-by').count(), 0);
    });
  }
  await withPage({ hash: '#/' }, async ({ page, stub }) => {
    await cookCake(page, stub, { on: true, what: 'all' }, '---\ntitle: Cake\n---\n\nBoil @eggs{4} for ~{8%minutes}.\n');
    assert.match(await stepText(page), /^Boil 4 eggs for/);
    assert.equal(scaleReqs(stub).length, 0, 'not weighable: nothing asked');
    assert.equal(await page.locator('.cook-ings-by').count(), 0);
  });
});
