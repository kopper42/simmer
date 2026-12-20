'use strict';
// "Install app" (the menu; js/core/install.js, js/views/install.js): where Chrome, Edge or Samsung
// Internet offer their own install dialog (`beforeinstallprompt`, simulated here: headless Chromium
// never sends it) the item opens that; on an iPhone or iPad it opens a sheet with the Share, "Add to
// Home Screen" steps; elsewhere and in the installed app there is no item.
const { test, after } = require('node:test');
const { withPage, closeBrowser, assert } = require('./lib/harness.cjs');
after(closeBrowser);

const IPHONE_SAFARI = 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_2 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.2 Mobile/15E148 Safari/604.1';
const IPHONE_CHROME = 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_2 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/131.0.6778.73 Mobile/15E148 Safari/604.1';
const PHONE = { width: 390, height: 844 };
const TITLE = 'Add Simmer to your Home Screen';
const NOTE = 'The installed app keeps its own sign-in, so you log in there once more.';

const menuBtn = (page) => page.getByRole('button', { name: /^Menu/ });
const items = async (page) => (await page.getByRole('menu', { name: 'Menu' }).getByRole('menuitem').allTextContents()).map((t) => t.trim());
const installItem = (page) => page.getByRole('menu', { name: 'Menu' }).getByRole('menuitem', { name: 'Install app' });

/** The menu's items, read with the menu open, then closed again. */
async function menuItems(page) {
  await menuBtn(page).click();
  await page.getByRole('menu', { name: 'Menu' }).waitFor();
  const got = await items(page);
  await page.keyboard.press('Escape');
  await page.getByRole('menu', { name: 'Menu' }).waitFor({ state: 'hidden' });
  return got;
}

/**
 * Send a fake `beforeinstallprompt` as Chrome would: its prompt() is counted in
 * window.__prompts and its userChoice answers `outcome`.
 */
const sendPrompt = (page, outcome) => page.evaluate((outcome) => {
  window.__prompts = window.__prompts || 0;
  const e = new Event('beforeinstallprompt', { cancelable: true });
  e.prompt = () => { window.__prompts += 1; return Promise.resolve(); };
  e.userChoice = Promise.resolve({ outcome, platform: 'web' });
  window.dispatchEvent(e);
  return e.defaultPrevented;
}, outcome);

/** Watch which script files the page asks for. */
function watchScripts(page) {
  const seen = [];
  page.on('request', (r) => { const p = new URL(r.url()).pathname; if (p.startsWith('/assets/')) seen.push(p); });
  return seen;
}

test('a desktop browser with no install dialog shows no "Install app"', () =>
  withPage({ hash: '#/' }, async ({ page }) => {
    await page.locator('.recipe-card').first().waitFor();
    const got = await menuItems(page);
    assert.ok(got.includes('Open on phone'));
    assert.ok(!got.includes('Install app'));
  }));

test('the browser’s dialog: the item comes with the event, right after "Open on phone"; it calls prompt() once; accepted, the item is gone', () =>
  withPage({ hash: '#/' }, async ({ page }) => {
    const seen = watchScripts(page);
    await page.locator('.recipe-card').first().waitFor();
    assert.equal(await sendPrompt(page, 'accepted'), true, 'the browser’s own banner is held back');
    await menuBtn(page).click();
    const got = await items(page);
    assert.equal(got[got.indexOf('Open on phone') + 1], 'Install app');
    assert.equal(await installItem(page).locator('svg[data-icon="download"]').count(), 1, 'the download icon');
    await installItem(page).click();
    await page.waitForFunction(() => window.__prompts === 1);
    // the answer comes, and the menu is drawn again without the item
    await page.waitForTimeout(50);
    assert.equal(await page.evaluate(() => window.__prompts), 1, 'prompt() once');
    assert.ok(!(await menuItems(page)).includes('Install app'), 'installed: no item');
    assert.equal(await page.getByRole('dialog').count(), 0, 'no sheet of ours');
    assert.ok(!seen.some((p) => p.endsWith('/js/views/install.js')), 'the iPhone sheet is not loaded');
  }));

test('the browser’s dialog dismissed: the item is gone until the browser sends a new event', () =>
  withPage({ hash: '#/' }, async ({ page }) => {
    await page.locator('.recipe-card').first().waitFor();
    await sendPrompt(page, 'dismissed');
    await menuBtn(page).click();
    await installItem(page).click();
    await page.waitForFunction(() => window.__prompts === 1);
    await page.waitForTimeout(50);
    assert.ok(!(await menuItems(page)).includes('Install app'), 'the event is used up');
    await sendPrompt(page, 'accepted');
    assert.ok((await menuItems(page)).includes('Install app'), 'back with a new event');
    // the browser says it was installed another way (its own menu): gone again
    await page.evaluate(() => window.dispatchEvent(new Event('appinstalled')));
    assert.ok(!(await menuItems(page)).includes('Install app'));
  }));

test('an open menu is not redrawn when the event comes; it shows the item once closed and opened again', () =>
  withPage({ hash: '#/' }, async ({ page }) => {
    await page.locator('.recipe-card').first().waitFor();
    await menuBtn(page).click();
    const before = await items(page);
    await sendPrompt(page, 'accepted');
    assert.deepEqual(await items(page), before, 'the open menu stays as it was');
    await page.keyboard.press('Escape');
    assert.ok((await menuItems(page)).includes('Install app'));
  }));

test('iPhone Safari: the item opens the sheet with the icon, the three steps for Safari, no note when nobody is logged in; Got it closes it', () =>
  withPage({ hash: '#/', viewport: PHONE, context: { userAgent: IPHONE_SAFARI, hasTouch: true, isMobile: true } }, async ({ page }) => {
    const seen = watchScripts(page);
    await page.reload();
    await page.waitForFunction(() => document.documentElement.dataset.ready === 'true');
    await page.locator('.recipe-card').first().waitFor();
    assert.ok(!seen.some((p) => p.endsWith('/js/views/install.js')), 'the sheet is not loaded at start-up');
    await menuBtn(page).click();
    const got = await items(page);
    assert.equal(got[got.indexOf('Open on phone') + 1], 'Install app');
    await installItem(page).click();
    const d = page.getByRole('dialog', { name: TITLE });
    await d.waitFor();
    assert.ok(seen.some((p) => p.endsWith('/js/views/install.js')), 'loaded on first use');
    assert.equal(await d.evaluate((n) => n.classList.contains('install-dialog')), true);
    const img = d.locator('img.install-icon');
    assert.equal(await img.getAttribute('src'), '/assets/img/apple-touch-icon.png');
    assert.ok(await img.evaluate((i) => i.complete && i.naturalWidth > 0), 'the icon loads');
    const steps = (await d.locator('ol.install-steps > li').allTextContents()).map((t) => t.replace(/\s+/g, ' ').trim());
    assert.deepEqual(steps, [
      'Tap Share in Safari’s bar. If you see no Share button, tap ··· first.',
      'Scroll down and tap Add to Home Screen.',
      'Tap Add.',
    ]);
    assert.deepEqual(await d.locator('ol.install-steps strong').allTextContents(), ['Share', 'Add to Home Screen', 'Add']);
    assert.equal(await d.locator('ol.install-steps li').nth(0).locator('svg[data-icon="share-ios"]').count(), 1, 'the Share glyph by Share');
    assert.equal(await d.locator('ol.install-steps li').nth(1).locator('svg[data-icon="add-square"]').count(), 1, 'the square with a plus by Add to Home Screen');
    assert.equal(await d.getByText(NOTE).count(), 0, 'no note for a visitor who is not logged in');
    assert.deepEqual((await d.locator('.dialog-foot button').allTextContents()).map((t) => t.trim()), ['Got it']);
    assert.equal(await page.evaluate(() => document.activeElement.textContent.trim()), 'Got it', 'the focus is on Got it');
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), 'no horizontal overflow');
    await d.getByRole('button', { name: 'Got it' }).click();
    await d.waitFor({ state: 'detached' });
    // the item stays: nothing tells the page that the icon was added
    assert.ok((await menuItems(page)).includes('Install app'));
  }));

test('iPhone Safari, logged in: the sheet says the installed app needs its own sign-in', () =>
  withPage({ hash: '#/', login: 'alice', viewport: PHONE, context: { userAgent: IPHONE_SAFARI, hasTouch: true, isMobile: true } }, async ({ page }) => {
    await page.locator('.recipe-card').first().waitFor();
    await menuBtn(page).click();
    await installItem(page).click();
    const d = page.getByRole('dialog', { name: TITLE });
    await d.waitFor();
    assert.equal(await d.getByText(NOTE).count(), 1);
    await page.keyboard.press('Escape');
    await d.waitFor({ state: 'detached' });
  }));

test('iPhone Chrome: the first step says where other browsers keep Share', () =>
  withPage({ hash: '#/', viewport: PHONE, context: { userAgent: IPHONE_CHROME, hasTouch: true, isMobile: true } }, async ({ page }) => {
    await page.locator('.recipe-card').first().waitFor();
    await menuBtn(page).click();
    await installItem(page).click();
    const d = page.getByRole('dialog', { name: TITLE });
    await d.waitFor();
    const first = (await d.locator('ol.install-steps > li').first().textContent()).replace(/\s+/g, ' ').trim();
    assert.equal(first, 'Tap Share, beside the address or in the browser’s menu.');
  }));

test('behind the login wall of a private server the item is there too, beside Theme and Log in', () =>
  withPage({ hash: '#/', viewport: PHONE, stub: { access: { preset: 'private' } }, context: { userAgent: IPHONE_SAFARI, hasTouch: true, isMobile: true } }, async ({ page }) => {
    await page.locator('#topbar.is-walled').waitFor({ state: 'attached' });
    const got = await menuItems(page);
    assert.ok(got.includes('Theme') && got.includes('Install app'), JSON.stringify(got));
    assert.ok(!got.includes('Open on phone'));
  }));

test('the installed app (display-mode: standalone) shows no item, also on an iPhone and after the event', () =>
  withPage({ hash: '#/', viewport: PHONE, context: { userAgent: IPHONE_SAFARI, hasTouch: true, isMobile: true } }, async ({ page }) => {
    await page.addInitScript(() => {
      const real = window.matchMedia.bind(window);
      window.matchMedia = (q) => {
        if (!/display-mode:\s*standalone/.test(q)) return real(q);
        return { matches: true, media: q, onchange: null, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {}, dispatchEvent: () => false };
      };
    });
    await page.reload();
    await page.waitForFunction(() => document.documentElement.dataset.ready === 'true');
    await page.locator('.recipe-card').first().waitFor();
    assert.ok(!(await menuItems(page)).includes('Install app'));
    await sendPrompt(page, 'accepted');
    assert.ok(!(await menuItems(page)).includes('Install app'));
  }));
