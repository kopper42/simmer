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
