'use strict';
// The meal plan's calendar feed (docs/MEAL_PLAN.md 14.7, views/meal-plan-feed.js and the feed's part
// of views/settings/meal-plan.js): "Calendar feed…" in the plan's More menu only while the feed is
// on, also for someone who may only see the plan; the dialog with "Add to calendar" (webcal://), the
// address with Copy, the QR code, the lines on Android and on who can read it, and Print (only the
// printed part in print); the feed switched off between the menu and the dialog; Settings with the
// switch, the past days and "Replace the address". Against tests/ui/lib/stub-meal-plan.cjs, at
// 360 and 1280px.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { PLAN_ON } = require('./lib/stub-meal-plan.cjs');
after(closeBrowser);

const NOW = '2026-12-16T12:00:00';
const SEED = { entries: [{ id: 'm1', day: '2026-12-16', recipe: 'shakshuka' }, { id: 'n1', day: '2026-12-17', note: 'Eating out, late; then home' }] };
const FEED_ON = { ...PLAN_ON, feed_enabled: true };
const DESKTOP = { width: 1280, height: 900 };
const PHONE = { width: 360, height: 800 };
const opts = (more = {}) => ({ hash: '#/plan', login: 'alice', fixedTime: NOW, viewport: DESKTOP, ...more, stub: { mealPlan: FEED_ON, mealPlanSeed: SEED, ...(more.stub || {}) } });
const toast = (page, text) => page.locator('#toasts .toast', { hasText: text });

async function ready(page) {
  await page.locator('.plan-week').waitFor();
}
async function openMenu(page) {
  await page.locator('.plan-more').click();
  return page.getByRole('menu');
}
async function openFeed(page) {
  await (await openMenu(page)).getByRole('menuitem', { name: 'Calendar feed…' }).click();
  const d = page.getByRole('dialog', { name: 'Calendar feed' });
  await d.locator('.plan-feed-add').waitFor();
  return d;
}

test('the feed off: no "Calendar feed…" in the More menu; on: there, also for someone who may only see the plan', () =>
  withPage(opts({ stub: { mealPlan: PLAN_ON } }), async ({ page }) => {
    await ready(page);
    const items = await (await openMenu(page)).getByRole('menuitem').allTextContents();
    assert.ok(!items.some((t) => /Calendar feed/.test(t)), JSON.stringify(items));
  }).then(() => withPage(opts({ stub: { access: { levels: { meal_plan_write: 'admin' } } } }), async ({ page }) => {
    await ready(page);
    // without the right to change the plan the menu holds only the feed
    const items = await (await openMenu(page)).getByRole('menuitem').allTextContents();
    assert.deepEqual(items.map((t) => t.trim()), ['Calendar feed…']);
  })));

for (const viewport of [DESKTOP, PHONE]) {
  test(`at ${viewport.width}px the dialog shows the webcal link, the address with Copy, the code and who can read it`, () =>
    withPage(opts({ viewport, context: { permissions: ['clipboard-read', 'clipboard-write'] } }), async ({ page, stub }) => {
      await ready(page);
      const d = await openFeed(page);
      await waitForRequests(stub, 'GET', '/api/meal-plan/feed');
      const token = stub.planState().feedToken;
      assert.equal(token.length, 43);
      const url = new URL(`/api/meal-plan/feed/${token}.ics`, stub.url).href;
      const webcal = url.replace(/^http:/, 'webcal:');
      const add = d.getByRole('link', { name: 'Add to calendar' });
      assert.equal(await add.getAttribute('href'), webcal);
      assert.equal(await d.getByRole('textbox', { name: 'Address' }).inputValue(), url);
      assert.match(await d.textContent(), /Android has no app that takes this link\. Add the address in Google Calendar on its web page, under “From URL”\./);
      assert.match(await d.textContent(), /Whoever has this address can read the meal plan, without logging in\./);
      assert.match(await d.textContent(), /restored from a backup the address changes/);
      // the code is a picture with a name; the printed part is not on screen
      assert.equal(await d.getByRole('img', { name: 'QR code to subscribe to the meal plan in a calendar' }).count(), 1);
      assert.equal(await d.locator('.plan-feed-print').isVisible(), false);
      // nothing of the dialog runs past the screen
      const box = await d.boundingBox();
      assert.ok(box.x >= 0 && box.x + box.width <= viewport.width + 1, JSON.stringify(box));
      // a second opening shows the same address
      await page.keyboard.press('Escape');
      const again = await openFeed(page);
      assert.equal(await again.getByRole('textbox', { name: 'Address' }).inputValue(), url);
      // Copy puts the address on the clipboard
      await again.getByRole('button', { name: 'Copy' }).click();
      await toast(page, 'The address is copied.').waitFor();
      assert.equal(await page.evaluate(() => navigator.clipboard.readText()), url);
      // the stub serves that address without a login
      const r = await page.evaluate((u) => fetch(u, { credentials: 'omit' }).then(async (x) => [x.status, x.headers.get('content-type'), await x.text()]), url);
      assert.equal(r[0], 200);
      assert.match(r[1], /^text\/calendar/);
      assert.match(r[2], /SUMMARY:Eating out\\, late\\; then home/);
    }));
}

test('Print shows only the printed part: the code, the address, the two lines on subscribing and who can read it', () =>
  withPage(opts(), async ({ page, stub }) => {
    await ready(page);
    const d = await openFeed(page);
    await page.evaluate(() => { window.print = () => { window.printed = (window.printed || 0) + 1; }; });
    await d.getByRole('button', { name: 'Print' }).click();
    assert.equal(await page.evaluate(() => window.printed), 1);
    await page.emulateMedia({ media: 'print' });
    const print = d.locator('.plan-feed-print');
    assert.equal(await print.isVisible(), true);
    const text = await print.textContent();
    const url = new URL(`/api/meal-plan/feed/${stub.planState().feedToken}.ics`, stub.url).href;
    assert.ok(text.includes(url), text);
    assert.match(text, /On an iPhone, an iPad or a Mac/);
    assert.match(text, /Android has no app that takes this link/);
    assert.match(text, /Whoever has this address can read the meal plan/);
    assert.equal(await print.locator('svg').count(), 1);
    for (const sel of ['.plan-feed-add', '.plan-feed-copy', '.plan-feed-lead', '.dialog-head', '.plan-week']) {
      assert.equal(await page.locator(sel).first().isVisible(), false, sel);
    }
    await page.emulateMedia({ media: 'screen' });
  }));

test('the feed switched off after the page was drawn: the dialog says so', () =>
  withPage(opts(), async ({ page, stub }) => {
    await ready(page);
    stub.opts.mealPlan = { ...PLAN_ON, feed_enabled: false };
    await (await openMenu(page)).getByRole('menuitem', { name: 'Calendar feed…' }).click();
    const d = page.getByRole('dialog', { name: 'Calendar feed' });
    await d.locator('.plan-feed-off').waitFor();
    assert.match(await d.textContent(), /The calendar feed is switched off/);
    assert.equal(stub.planState().feedToken, undefined, 'no token is made while the feed is off');
  }));

test('Settings: the feed\'s switch and past days under the plan, and "Replace the address" with a question first', () =>
  withPage({ login: 'admin', hash: '#/settings/meal-plan', allowHttp: [404], stub: { mealPlan: FEED_ON, accounts: [{ name: 'admin', password: 'adminpass', role: 'admin' }] } }, async ({ page, stub }) => {
    const r = page.getByRole('region', { name: 'Meal plan', exact: true });
    await r.waitFor();
    const feed = r.getByRole('checkbox', { name: 'Calendar feed' }).or(r.getByRole('switch', { name: 'Calendar feed' }));
    assert.equal(await feed.isChecked(), true);
    const past = r.getByRole('spinbutton', { name: 'Keep past days in the calendar feed for' }).or(r.getByRole('textbox', { name: 'Keep past days in the calendar feed for' }));
    assert.equal(await past.inputValue(), '30');
    // a token exists; replacing asks first, Cancel keeps it
    const before = (await page.evaluate(() => fetch('/api/meal-plan/feed').then((x) => x.json()))).token;
    await r.getByRole('button', { name: 'Replace the address' }).click();
    const q = page.getByRole('dialog', { name: 'Replace the calendar feed’s address?' });
    await q.getByRole('button', { name: 'Cancel' }).click();
    assert.equal(stub.planState().feedToken, before);
    await r.getByRole('button', { name: 'Replace the address' }).click();
    await q.getByRole('button', { name: 'Replace the address' }).click();
    await toast(page, 'The calendar feed has a new address.').waitFor();
    assert.notEqual(stub.planState().feedToken, before);
    assert.equal(stub.log.filter((x) => x.method === 'POST' && x.path === '/api/meal-plan/feed/replace').length, 1);
    // the old address answers 404, the new one 200
    const st = (t) => page.evaluate((u) => fetch(u).then((x) => x.status), `/api/meal-plan/feed/${t}.ics`);
    assert.equal(await st(before), 404);
    assert.equal(await st(stub.planState().feedToken), 200);
    // switched off: the past days and Replace go out of sight; saving sends the switch
    await feed.uncheck();
    assert.equal(await past.isVisible(), false);
    await r.getByRole('button', { name: 'Save', exact: true }).click();
    await waitForRequests(stub, 'PUT', '/api/settings');
    assert.deepEqual(stub.log.filter((x) => x.method === 'PUT' && x.path === '/api/settings').at(-1).body.set, { 'meal_plan.feed_enabled': false });
    const me = await page.evaluate(() => fetch('/api/me').then((x) => x.json()));
    assert.equal(me.meal_plan.feed_enabled, false);
  }));
