'use strict';
// "Keep screen on" on the recipe page (views/recipe.js, core/wake-lock.js) with a fake
// navigator.wakeLock: on by default, toggling and the stored choice, release on leaving and the
// lock asked for again on return, the hand-over to cook mode and back, refusals, and no menu
// item at all in a browser without the API.
const { test, after } = require('node:test');
const { withPage, closeBrowser, assert } = require('./lib/harness.cjs');
after(closeBrowser);
const ready = (page) => page.waitForFunction(() => document.documentElement.dataset.ready === 'true');
const R = '#/r/garlic-pasta';
const fake = () => {
  const wl = { requests: 0, releases: 0, refuse: false, sentinels: [] };
  window.__wl = wl;
  Object.defineProperty(navigator, 'wakeLock', { configurable: true, value: { request: async () => {
    wl.requests += 1;
    if (wl.refuse || sessionStorage.getItem('refuse')) throw new DOMException('no', 'NotAllowedError');
    const ls = [];
    const s = { released: false, addEventListener: (t, f) => ls.push(f), release: async () => { if (s.released) return; s.released = true; wl.releases += 1; ls.forEach((f) => f()); } };
    wl.sentinels.push(s); return s;
  } } });
};
const openMore = async (page) => { await page.getByRole('button', { name: 'More actions' }).click(); return page.getByRole('menu', { name: 'More actions' }); };
const wl = (page) => page.evaluate(() => ({ ...window.__wl, sentinels: window.__wl.sentinels.length, stored: localStorage.getItem('simmer-keep-awake') }));

test('keep screen on: toggle, persist, leave, refuse', () => withPage({ hash: R }, async ({ page }) => {
  await page.addInitScript(fake);
  await page.reload(); await ready(page);
  await page.getByRole('heading', { level: 1 }).waitFor();
  await page.waitForFunction(() => window.__wl.requests === 1);
  let s = await wl(page);
  assert.deepEqual([s.requests, s.releases, s.stored], [1, 0, null], 'on by default: asked at once, nothing stored');
  let m = await openMore(page);
  const on = m.getByRole('menuitemcheckbox', { name: 'Screen stays on' });
  assert.equal(await on.getAttribute('aria-checked'), 'true');
  assert.deepEqual((await m.locator('.menu-item').allTextContents()).map((x) => x.trim()), ['Download .cook', 'Share', 'Print', 'History', 'Screen stays on']);
  // turning it off releases at once and is kept
  await on.click();
  await page.waitForFunction(() => window.__wl.releases === 1);
  assert.equal(await page.locator('.toast').count(), 0, 'no toast: the tick is the answer');
  s = await wl(page);
  assert.deepEqual([s.requests, s.releases, s.stored], [1, 1, 'false']);
  m = await openMore(page);
  const off = m.getByRole('menuitemcheckbox', { name: 'Keep screen on' });
  assert.equal(await off.getAttribute('aria-checked'), 'false');
  await off.click();
  await page.waitForFunction(() => window.__wl.requests === 2);
  s = await wl(page);
  assert.deepEqual([s.requests, s.releases, s.stored], [2, 1, 'true']);
  m = await openMore(page);
  assert.equal(await m.getByRole('menuitemcheckbox', { name: 'Screen stays on' }).getAttribute('aria-checked'), 'true');
  // a setting that is on does not take the focus when the menu opens (a chosen radio item would)
  assert.equal(await page.evaluate(() => document.activeElement.textContent.trim()), 'Download .cook');
  await page.keyboard.press('Escape');
  // leaving releases
  await page.evaluate(() => { location.hash = '#/'; });
  await page.waitForFunction(() => document.documentElement.dataset.route === 'home');
  await page.waitForFunction(() => window.__wl.releases === 2);
  await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
  assert.equal((await wl(page)).requests, 2, 'no request after leaving');
  // coming back holds it again (stored)
  await page.evaluate((h) => { location.hash = h; }, R);
  await page.waitForFunction(() => window.__wl.requests === 3);
  m = await openMore(page);
  await m.getByRole('menuitemcheckbox', { name: 'Screen stays on' }).waitFor();
  await page.keyboard.press('Escape');
  // into cook mode: recipe lock released, cook mode takes its own
  await page.getByRole('link', { name: 'Cook' }).click();
  await page.locator('.cook-text').waitFor();
  await page.waitForFunction(() => window.__wl.requests === 4 && window.__wl.releases === 3);
  await page.getByRole('link', { name: 'Exit' }).click();
  await page.waitForFunction(() => window.__wl.requests === 5 && window.__wl.releases === 4);
  // toggle off releases at once
  m = await openMore(page);
  await m.getByRole('menuitemcheckbox', { name: 'Screen stays on' }).click();
  await page.waitForFunction(() => window.__wl.releases === 5);
  assert.equal(await page.locator('.toast').count(), 0, 'no toast: the tick is the answer');
  s = await wl(page);
  assert.deepEqual([s.requests, s.releases, s.stored], [5, 5, 'false']);
  // refused on a click: back to off, toast, stored false
  await page.evaluate(() => { window.__wl.refuse = true; });
  m = await openMore(page);
  await m.getByRole('menuitemcheckbox', { name: 'Keep screen on' }).click();
  await page.getByText('The browser would not keep the screen on.').waitFor();
  s = await wl(page);
  assert.deepEqual([s.requests, s.stored], [6, 'false']);
  m = await openMore(page);
  assert.equal(await m.getByRole('menuitemcheckbox', { name: 'Keep screen on' }).getAttribute('aria-checked'), 'false');
  await page.keyboard.press('Escape');
  // refused on arriving with the choice stored: quiet, choice kept
  await page.evaluate(() => { localStorage.setItem('simmer-keep-awake', 'true'); sessionStorage.setItem('refuse', '1'); });
  await page.reload(); await ready(page);
  await page.waitForFunction(() => window.__wl.requests === 1);
  await page.waitForTimeout(200);
  assert.equal(await page.getByText('The browser would not keep the screen on.').count(), 0);
  assert.equal((await wl(page)).stored, 'true');
  m = await openMore(page);
  await m.getByRole('menuitemcheckbox', { name: 'Keep screen on' }).waitFor();
  await page.keyboard.press('Escape');
  // refused on arriving with nothing stored (the default): quiet too, and still nothing stored
  await page.evaluate(() => { localStorage.removeItem('simmer-keep-awake'); });
  await page.reload(); await ready(page);
  await page.waitForFunction(() => window.__wl.requests === 1);
  await page.waitForTimeout(200);
  assert.equal(await page.getByText('The browser would not keep the screen on.').count(), 0);
  assert.equal((await wl(page)).stored, null);
  m = await openMore(page);
  await m.getByRole('menuitemcheckbox', { name: 'Keep screen on' }).waitFor();
}));

test('keep screen on: not offered without the API', () => withPage({ hash: R }, async ({ page }) => {
  await page.addInitScript(() => { delete Navigator.prototype.wakeLock; delete navigator.wakeLock; });
  await page.reload(); await ready(page);
  const m = await openMore(page);
  assert.deepEqual((await m.locator('.menu-item').allTextContents()).map((x) => x.trim()), ['Download .cook', 'Share', 'Print', 'History']);
}));
