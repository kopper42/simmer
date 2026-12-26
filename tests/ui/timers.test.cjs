'use strict';
// Timers (core/timers.js and the timer chips from core/render.js): the countdown on the chip,
// the dock (pause/resume, +1 minute, cancel), "done" with an announcement, and timers that keep
// running while the user moves around the app.
const { test, after } = require('node:test');
const { withPage, closeBrowser, assert } = require('./lib/harness.cjs');
after(closeBrowser);

const chipLabels = (page) => page.locator('main .chip-timer .chip-label').allTextContents();

test('timer chips count down and finish', () =>
  withPage({ hash: '#/r/garlic-pasta', clock: true }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    const chips = page.locator('main button.chip-timer');
    assert.deepEqual(await chipLabels(page), ['2 minutes', 'boil · 10 minutes']);
    assert.equal(await chips.nth(0).getAttribute('aria-label'), 'Start timer: 2 minutes');
    await chips.nth(0).click();
    assert.equal(await chips.nth(0).getAttribute('class'), 'chip chip-timer is-running');
    assert.equal(await chips.nth(0).locator('.chip-label').textContent(), '2:00');
    await page.clock.runFor(61_000);
    assert.equal(await chips.nth(0).locator('.chip-label').textContent(), '0:59');
    assert.match(await chips.nth(0).getAttribute('aria-label'), /^Running: .* left of 2 minutes\. Pause$/);
    await page.clock.runFor(60_000);
    assert.equal(await chips.nth(0).getAttribute('class'), 'chip chip-timer is-done');
    assert.equal(await chips.nth(0).locator('.chip-label').textContent(), 'Done');
    // finishing is announced assertively
    await page.clock.runFor(100);
    assert.match(await page.locator('[data-announcer=assertive]').textContent(), /^Timer done: /);
    await chips.nth(0).click();
    assert.equal(await chips.nth(0).locator('.chip-label').textContent(), '2 minutes');
    assert.equal(await chips.nth(0).getAttribute('class'), 'chip chip-timer');
  }));

test('the dock: one row per timer with pause/resume, +1 minute and cancel', () =>
  withPage({ hash: '#/r/garlic-pasta', clock: true }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    // Time moves only with runFor below: an installed clock also follows real time, and on a
    // busy machine (parallel test files) a second could pass between the clicks.
    await page.clock.pauseAt(await page.evaluate(() => Date.now() + 1000));
    const dock = page.getByRole('region', { name: 'Timers' });
    assert.equal(await dock.locator('.timer-item').count(), 0);
    assert.equal(await dock.isVisible(), false, 'an empty dock is not shown');
    const chips = page.locator('main button.chip-timer');
    await chips.nth(0).click();
    await chips.nth(1).click();
    const rows = dock.locator('.timer-item');
    assert.equal(await rows.count(), 2);
    assert.equal(await dock.isVisible(), true);
    const first = rows.nth(0);
    assert.match(await first.textContent(), /Garlic Pasta/);
    assert.equal(await first.locator('.timer-clock').textContent(), '2:00');
    // pause: the time stands still, the chip says paused
    await first.getByRole('button', { name: /^Pause: / }).click();
    await page.clock.runFor(30_000);
    assert.equal(await first.locator('.timer-clock').textContent(), '2:00');
    assert.match(await chips.nth(0).getAttribute('class'), /is-paused/);
    await first.getByRole('button', { name: /^Resume: / }).click();
    await page.clock.runFor(10_000);
    assert.equal(await first.locator('.timer-clock').textContent(), '1:50');
    await first.getByRole('button', { name: /^Add 1 minute: / }).click();
    await page.clock.runFor(300);
    assert.equal(await first.locator('.timer-clock').textContent(), '2:50');
    // cancel removes it; the chip is back to its text
    await first.getByRole('button', { name: /^Cancel: / }).click();
    assert.equal(await rows.count(), 1);
    assert.equal(await chips.nth(0).locator('.chip-label').textContent(), '2 minutes');
    assert.equal(await rows.nth(0).locator('.timer-clock').textContent(), '9:20', 'the other timer was never paused');
    // the main area keeps room for the dock
    assert.ok(await page.evaluate(() => parseInt(getComputedStyle(document.documentElement).getPropertyValue('--dock-h'), 10) > 0));
  }));

test('timers keep running while the user moves around, and after a reload', () =>
  withPage({ hash: '#/r/garlic-pasta', clock: true }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    await page.locator('main button.chip-timer').nth(0).click();
    await page.evaluate(() => { location.hash = '#/r/bread'; });
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    await page.clock.runFor(20_000);
    const row = page.getByRole('region', { name: 'Timers' }).locator('.timer-item');
    assert.equal(await row.count(), 1);
    assert.equal(await row.locator('.timer-clock').textContent(), '1:40');
    await page.evaluate(() => { location.hash = '#/r/garlic-pasta'; });
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    assert.equal(await page.locator('main button.chip-timer .chip-label').nth(0).textContent(), '1:40', 'the chip finds its timer again');
    await page.reload();
    await page.waitForFunction(() => document.documentElement.dataset.ready === 'true');
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    assert.equal(await row.count(), 1, 'kept for the tab across a reload');
    assert.match(await row.locator('.timer-clock').textContent(), /^1:[34]\d$/);
  }));

test('one timer per chip: pressing a running chip pauses it instead of starting another', () =>
  withPage({ hash: '#/r/garlic-pasta', clock: true }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    const chip = page.locator('main button.chip-timer').nth(0);
    await chip.click();
    await chip.click();
    assert.equal(await page.locator('#timer-dock .timer-item').count(), 1);
    assert.match(await chip.getAttribute('class'), /is-paused/);
    assert.match(await chip.getAttribute('aria-label'), /^Paused: .* Resume$/);
  }));

// ---- ad-hoc timers (started without a chip), "Start again", the alarm and the tab title ----

// the same module instance the page uses (the stub serves unversioned addresses)
const startAdhoc = (page, opts) => page.evaluate((o) => import('/assets/js/core/timers.js').then((m) => m.start(o)), opts);
// counts the alarm patterns: every pattern vibrates once
const countAlarms = (page) => page.evaluate(() => {
  window.__alarms = 0;
  Object.defineProperty(navigator, 'vibrate', { configurable: true, value: () => { window.__alarms += 1; return true; } });
});
const alarms = (page) => page.evaluate(() => window.__alarms);

test('ad-hoc timers: labelled by their length, one row each', () =>
  withPage({ hash: '#/r/garlic-pasta', clock: true }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    await startAdhoc(page, { seconds: 600 });
    await startAdhoc(page, { seconds: 600 });
    await startAdhoc(page, { seconds: 450, label: '  ' });
    await startAdhoc(page, { seconds: 3600, label: 'Eggs' });
    const rows = page.getByRole('region', { name: 'Timers' }).locator('.timer-item');
    assert.equal(await rows.count(), 4, 'the same length twice gives two timers');
    assert.deepEqual(await rows.locator('.timer-label').allTextContents(), ['10 minutes', '10 minutes', '7 minutes 30 seconds', 'Eggs']);
    const list = await page.evaluate(() => import('/assets/js/core/timers.js').then((m) => m.list()));
    assert.ok(list.every((t) => t.adhoc === true));
    assert.deepEqual(list.map((t) => t.initial), [600, 600, 450, 3600]);
    assert.equal(new Set(list.map((t) => t.key)).size, 4);
    // a chip timer is not ad hoc
    await page.locator('main button.chip-timer').nth(0).click();
    const chipTimer = (await page.evaluate(() => import('/assets/js/core/timers.js').then((m) => m.list()))).at(-1);
    assert.equal(chipTimer.adhoc, false);
    assert.equal(chipTimer.label, 'Step 1', 'a chip passes its own label');
  }));

test('ad-hoc timers started after a reload do not take the place of the restored ones', () =>
  withPage({ hash: '#/r/garlic-pasta', clock: true }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    await startAdhoc(page, { seconds: 300 });
    await startAdhoc(page, { seconds: 600 });
    await page.reload();
    await page.waitForFunction(() => document.documentElement.dataset.ready === 'true');
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    const rows = page.getByRole('region', { name: 'Timers' }).locator('.timer-item');
    assert.equal(await rows.count(), 2);
    await startAdhoc(page, { seconds: 120 });
    assert.equal(await rows.count(), 3);
    assert.deepEqual(await rows.locator('.timer-label').allTextContents(), ['5 minutes', '10 minutes', '2 minutes']);
  }));

test('timers kept by older code (no initial, no adhoc) still run and finish', () =>
  withPage({ hash: '#/r/garlic-pasta', clock: true }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    await page.evaluate(() => sessionStorage.setItem('simmer-timers', JSON.stringify([
      { id: 'timer-1-old', key: 't1', label: 'Timer', recipeId: null, recipeTitle: null, seconds: 30, state: 'running', endAt: Date.now() + 30000, left: 30 }])));
    await page.reload();
    await page.waitForFunction(() => document.documentElement.dataset.ready === 'true');
    const row = page.getByRole('region', { name: 'Timers' }).locator('.timer-item');
    assert.equal(await row.count(), 1);
    await startAdhoc(page, { seconds: 60 });
    assert.equal(await row.count(), 2, 'a new timer does not land on the old "t1" key');
    await page.clock.runFor(31_000);
    const first = row.nth(0);
    assert.equal(await first.locator('.timer-clock').textContent(), 'Done');
    assert.equal(await first.getByRole('button', { name: /^Start again: / }).count(), 0, 'an old timer is not ad hoc');
    await first.getByRole('button', { name: 'Dismiss: Timer' }).click();
    assert.equal(await row.count(), 1);
  }));

test('"Start again" runs a finished ad-hoc timer for its first length; chip timers have none', () =>
  withPage({ hash: '#/r/garlic-pasta', clock: true }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    await startAdhoc(page, { seconds: 90, label: 'Eggs' });
    const rows = page.getByRole('region', { name: 'Timers' }).locator('.timer-item');
    const row = rows.nth(0);
    assert.equal(await row.getByRole('button', { name: /^Start again: / }).count(), 0, 'not while it runs');
    await page.clock.runFor(91_000);
    assert.equal(await row.locator('.timer-clock').textContent(), 'Done');
    const titles = await row.locator('.timer-actions button').evaluateAll((bs) => bs.map((b) => b.title));
    assert.deepEqual(titles, ['Start again', 'Add 1 minute', 'Dismiss'], 'Start again comes first');
    await row.getByRole('button', { name: 'Start again: Eggs' }).click();
    assert.equal(await row.locator('.timer-clock').textContent(), '1:30');
    assert.equal(await rows.count(), 1, 'the same row, not a new one');
    // after +1 minute, Start again still runs the first length
    await row.getByRole('button', { name: 'Add 1 minute: Eggs' }).click();
    await page.clock.runFor(151_000);
    assert.equal(await row.locator('.timer-clock').textContent(), 'Done');
    await row.getByRole('button', { name: 'Add 1 minute: Eggs' }).click();
    await page.clock.runFor(61_000);
    assert.equal(await row.locator('.timer-clock').textContent(), 'Done');
    await row.getByRole('button', { name: 'Start again: Eggs' }).click();
    assert.equal(await row.locator('.timer-clock').textContent(), '1:30');
    // a finished chip timer has no Start again (it is reset from its chip)
    await page.locator('main button.chip-timer').nth(0).click();
    await page.clock.runFor(121_000);
    const chipRow = rows.nth(1);
    assert.equal(await chipRow.locator('.timer-clock').textContent(), 'Done');
    assert.deepEqual(await chipRow.locator('.timer-actions button').evaluateAll((bs) => bs.map((b) => b.title)), ['Add 1 minute', 'Dismiss']);
  }));

test('the alarm repeats every 5 seconds until dismissed, for at most a minute', () =>
  withPage({ hash: '#/r/garlic-pasta', clock: true }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    await countAlarms(page);
    const rows = page.getByRole('region', { name: 'Timers' }).locator('.timer-item');
    await startAdhoc(page, { seconds: 10, label: 'A' });
    await page.clock.runFor(10_500);
    assert.equal(await alarms(page), 1, 'once when it finishes');
    await page.clock.runFor(5_000);
    assert.equal(await alarms(page), 2);
    await page.clock.runFor(10_000);
    assert.equal(await alarms(page), 4);
    // a second finished timer does not add a pattern of its own every 5 s
    await startAdhoc(page, { seconds: 1, label: 'B' });
    await page.clock.runFor(1_500);
    const atB = await alarms(page);
    assert.equal(atB, 5, 'B finishing sounds once');
    await page.clock.runFor(10_000);
    assert.equal(await alarms(page), atB + 2, 'one pattern per 5 seconds for both');
    // dismissing both stops it
    await rows.nth(1).getByRole('button', { name: 'Dismiss: B' }).click();
    await rows.nth(0).getByRole('button', { name: 'Dismiss: A' }).click();
    const atDismiss = await alarms(page);
    await page.clock.runFor(20_000);
    assert.equal(await alarms(page), atDismiss, 'no alarm after dismiss');
    // left alone, it stops by itself a minute after it finished: 0, 5, ... 55 s = 12 patterns
    await startAdhoc(page, { seconds: 5, label: 'C' });
    await page.evaluate(() => { window.__alarms = 0; });
    await page.clock.runFor(5_100);
    await page.clock.runFor(120_000);
    assert.equal(await alarms(page), 12);
    assert.equal(await rows.locator('.timer-clock').textContent(), 'Done', 'still in the dock');
    // and "+1 minute" stops it too
    await rows.nth(0).getByRole('button', { name: 'Dismiss: C' }).click();
    await startAdhoc(page, { seconds: 5, label: 'D' });
    await page.clock.runFor(5_100);
    await page.evaluate(() => { window.__alarms = 0; });
    await rows.nth(0).getByRole('button', { name: 'Add 1 minute: D' }).click();
    await page.clock.runFor(20_000);
    assert.equal(await alarms(page), 0);
  }));

test('the alarm stops when a finished chip timer is reset from its chip', () =>
  withPage({ hash: '#/r/garlic-pasta', clock: true }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    await countAlarms(page);
    const chip = page.locator('main button.chip-timer').nth(0);
    await chip.click();
    await page.clock.runFor(120_500);
    assert.equal(await alarms(page), 1);
    await chip.click();
    await page.clock.runFor(20_000);
    assert.equal(await alarms(page), 1);
  }));

test('the tab title shows the soonest countdown or "Timer done", never twice', () =>
  withPage({ hash: '#/r/garlic-pasta', clock: true }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    const base = 'Garlic Pasta · Simmer';
    assert.equal(await page.title(), base);
    const rows = page.getByRole('region', { name: 'Timers' }).locator('.timer-item');
    await startAdhoc(page, { seconds: 600, label: 'Long' });
    await startAdhoc(page, { seconds: 450, label: 'Short' });
    assert.equal(await page.title(), `7:30 · ${base}`, 'the timer that ends soonest');
    await page.clock.runFor(1_000);
    assert.equal(await page.title(), `7:29 · ${base}`);
    // paused timers alone give no prefix
    await rows.nth(0).getByRole('button', { name: 'Pause: Long' }).click();
    await rows.nth(1).getByRole('button', { name: 'Pause: Short' }).click();
    assert.equal(await page.title(), base);
    await rows.nth(0).getByRole('button', { name: 'Resume: Long' }).click();
    assert.match(await page.title(), /^9:5\d · Garlic Pasta · Simmer$/);
    // a navigation: the new page's title, with the prefix, once
    await page.evaluate(() => { location.hash = '#/r/bread'; });
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    await page.clock.runFor(300);
    assert.match(await page.title(), /^9:\d\d · Bread · Simmer$/);
    await page.clock.runFor(5_000);
    assert.match(await page.title(), /^9:\d\d · Bread · Simmer$/);
    // a finished timer: "Timer done", even while another runs
    await rows.nth(1).getByRole('button', { name: 'Resume: Short' }).click();
    await page.clock.runFor(460_000);
    assert.equal(await page.title(), 'Timer done · Bread · Simmer');
    // the alarm is over, the timer still there: a navigation keeps the prefix
    await page.clock.runFor(70_000);
    await page.evaluate(() => { location.hash = '#/r/garlic-pasta'; });
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    await page.clock.runFor(300);
    assert.equal(await page.title(), `Timer done · ${base}`);
    // dismissing the finished timer: the countdown of the one still running; dismissing the last
    // gives the view's own title back at once
    await rows.nth(1).getByRole('button', { name: 'Dismiss: Short' }).click();
    assert.match(await page.title(), /^1:0\d · Garlic Pasta · Simmer$/);
    await rows.nth(0).getByRole('button', { name: 'Cancel: Long' }).click();
    assert.equal(await page.title(), base);
  }));
