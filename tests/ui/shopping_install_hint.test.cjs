'use strict';
// The install hint on the shopping list (views/shopping-list.js installHint, core/install.js): a
// card fixed to the bottom of a phone's screen when Simmer can be installed, answered once per
// browser (localStorage `simmer-install-hint`). Chromium headless sends no real
// `beforeinstallprompt`, so the tests send a made-up one with a fake prompt() and userChoice.
const { test, after } = require('node:test');
const { withPage, closeBrowser, assert } = require('./lib/harness.cjs');
const { ON, SAMPLE } = require('./lib/stub-shopping.cjs');
after(closeBrowser);

const STUB = { shopping: ON, shoppingSeed: SAMPLE };
const PHONE = { width: 360, height: 740 };
const IPHONE = { userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1' };
const TITLE = 'Keep Simmer on your home screen';
const KEY = 'simmer-install-hint';

const card = (page) => page.locator('section.shop-install');
async function ready(page) {
  await page.getByRole('heading', { name: 'Groceries', level: 1 }).waitFor();
}
/** The browser says Simmer can be installed; `window.__prompts` counts the dialogs shown. */
async function installable(page, outcome = 'dismissed') {
  await page.evaluate((outcome) => {
    window.__prompts = 0;
    const e = new Event('beforeinstallprompt', { cancelable: true });
    e.prompt = async () => { window.__prompts += 1; };
    e.userChoice = Promise.resolve({ outcome });
    window.dispatchEvent(e);
  }, outcome);
}
const stored = (page) => page.evaluate((k) => localStorage.getItem(k), KEY);

test('no card on a wide screen, even when Simmer can be installed', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB }, async ({ page }) => {
    await ready(page);
    await installable(page);
    await page.waitForTimeout(100);
    assert.equal(await card(page).count(), 0);
  }));

test('no card on a phone while Simmer cannot be installed', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB, viewport: PHONE }, async ({ page }) => {
    await ready(page);
    await page.waitForTimeout(100);
    assert.equal(await card(page).count(), 0);
  }));

test('on a phone the card comes when the browser allows installing: title, text, buttons; no focus; it survives a redraw', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB, viewport: PHONE }, async ({ page, stub }) => {
    await ready(page);
    assert.equal(await card(page).count(), 0);
    await page.locator('h1').focus();
    await installable(page);
    const c = page.getByRole('region', { name: TITLE });
    await c.waitFor();
    assert.equal(await c.getByRole('heading', { name: TITLE }).count(), 1);
    assert.equal((await c.locator('.shop-install-text').textContent()).trim(), 'The list opens in one tap.');
    assert.equal(await c.locator('img').getAttribute('alt'), '');
    assert.equal(await c.getByRole('button', { name: 'Not now' }).count(), 1);
    assert.equal(await c.getByRole('button', { name: 'Install' }).count(), 1);
    // the icon loads from this build's assets
    assert.ok(await c.locator('img').evaluate((i) => i.complete && i.naturalWidth > 0), 'icon loaded');
    // it never takes the focus
    assert.equal(await page.evaluate(() => document.activeElement.tagName), 'H1');
    // the same element after a redraw (the grouping switch draws the page again)
    await page.evaluate(() => { window.__card = document.querySelector('.shop-install'); });
    await page.getByRole('radio', { name: 'By recipe' }).click();
    await page.waitForTimeout(100);
    assert.equal(await page.evaluate(() => window.__card === document.querySelector('.shop-install') && window.__card.isConnected), true);
    // a change made elsewhere: the next poll reads the list and draws it again, with the focus
    // still on the card's button
    await c.getByRole('button', { name: 'Not now' }).focus();
    stub.shopEdit('groceries', (st, list) => { for (const it of st.items.values()) if (it.list_id === list.id && it.id !== 'onions') it.checked = true; });
    await page.waitForFunction(() => /^1 to buy/.test(document.querySelector('.shop-lead').textContent), null, { timeout: 8000 });
    await page.waitForTimeout(100);
    assert.equal(await page.evaluate(() => window.__card === document.querySelector('.shop-install') && window.__card.isConnected), true);
    assert.equal(await page.evaluate(() => document.activeElement.textContent.trim()), 'Not now');
    // the browser withdraws the offer (installed elsewhere): the card goes, nothing is stored
    await page.evaluate(() => window.dispatchEvent(new Event('appinstalled')));
    await card(page).waitFor({ state: 'detached' });
    assert.equal(await stored(page), null);
  }));

test('with offline lists allowed the text says it works without a connection', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: { ...STUB, shopping: { ...ON, offline: true } }, viewport: PHONE }, async ({ page }) => {
    await ready(page);
    await installable(page);
    await card(page).waitFor();
    assert.equal((await card(page).locator('.shop-install-text').textContent()).trim(), 'The list opens in one tap and works without a connection.');
  }));

test('"Not now" takes the card away, stores the answer, and it stays away after a reload', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB, viewport: PHONE }, async ({ page }) => {
    await ready(page);
    await installable(page);
    await card(page).getByRole('button', { name: 'Not now' }).click();
    await card(page).waitFor({ state: 'detached' });
    assert.ok(await stored(page));
    assert.equal(await page.evaluate(() => window.__prompts), 0);
    // the focus is not lost: the page's title has it
    assert.equal(await page.evaluate(() => document.activeElement.tagName), 'H1');
    await page.reload();
    await ready(page);
    await installable(page);
    await page.waitForTimeout(200);
    assert.equal(await card(page).count(), 0);
  }));

test('"Install" takes the card away, stores the answer and shows the browser\'s dialog once', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB, viewport: PHONE }, async ({ page }) => {
    await ready(page);
    await installable(page, 'accepted');
    await card(page).getByRole('button', { name: 'Install' }).click();
    await card(page).waitFor({ state: 'detached' });
    assert.ok(await stored(page));
    await page.waitForFunction(() => window.__prompts === 1);
    await page.waitForTimeout(100);
    assert.equal(await page.evaluate(() => window.__prompts), 1);
    assert.equal(await card(page).count(), 0);
  }));

test('on an iPhone the card is there at once, and "Install" opens the steps', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB, viewport: PHONE, context: { ...IPHONE, hasTouch: true, isMobile: true } }, async ({ page }) => {
    await ready(page);
    await card(page).waitFor();
    await card(page).getByRole('button', { name: 'Install' }).click();
    await page.getByRole('dialog', { name: 'Add Simmer to your Home Screen' }).waitFor();
    assert.equal(await card(page).count(), 0);
    assert.ok(await stored(page));
  }));

test('an answer stored earlier means no card', () =>
  withPage({ hash: '#/', login: 'alice', stub: STUB, viewport: PHONE }, async ({ page }) => {
    await page.evaluate((k) => localStorage.setItem(k, 'no'), KEY);
    await page.evaluate(() => { location.hash = '#/shopping'; });
    await ready(page);
    await installable(page);
    await page.waitForTimeout(200);
    assert.equal(await card(page).count(), 0);
  }));

test('the card leaves the last line clear at the end of the page, and sits above the timer dock', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB, viewport: PHONE }, async ({ page }) => {
    await ready(page);
    await installable(page);
    await card(page).waitFor();
    await page.waitForTimeout(100);
    const box = await card(page).boundingBox();
    assert.ok(Math.abs(box.x - 12) < 1 && Math.abs(PHONE.width - box.x - box.width - 12) < 1, JSON.stringify(box));
    assert.ok(Math.abs(PHONE.height - box.y - box.height - 12) < 1, JSON.stringify(box));
    // scrolled to the end: the last line and the foot are above the card
    await page.evaluate(() => window.scrollTo(0, document.documentElement.scrollHeight));
    await page.waitForTimeout(100);
    const top = (await card(page).boundingBox()).y;
    const last = await page.locator('.shop-line').last().boundingBox();
    assert.ok(last.y + last.height <= top, `last line ${JSON.stringify(last)} under the card at ${top}`);
    const foot = await page.locator('.footer-line').boundingBox();
    assert.ok(foot.y + foot.height <= top, `foot ${JSON.stringify(foot)} under the card at ${top}`);
    // a timer dock 80px high: the card moves up by as much
    await page.evaluate(() => document.documentElement.style.setProperty('--dock-h', '80px'));
    const raised = await card(page).boundingBox();
    assert.ok(Math.abs(PHONE.height - raised.y - raised.height - 12 - 80) < 1, JSON.stringify(raised));
  }));

test('the card is not printed', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB, viewport: PHONE }, async ({ page }) => {
    await ready(page);
    await installable(page);
    await card(page).waitFor();
    await page.emulateMedia({ media: 'print' });
    assert.equal(await card(page).isVisible(), false);
  }));
