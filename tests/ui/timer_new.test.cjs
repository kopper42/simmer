'use strict';
// "Start a timer" (views/timer-new.js): a timer of any length from the top bar, not from a recipe
// step. Presets, a time of your own with an optional name, Enter, the three errors, the phone's
// bottom sheet, where the focus goes, and who has the button.
const { test, after } = require('node:test');
const { withPage, closeBrowser, assert } = require('./lib/harness.cjs');
after(closeBrowser);

const PHONE = { width: 360, height: 740 };
const rows = (page) => page.getByRole('region', { name: 'Timers' }).locator('.timer-item');
const focusedName = (page) => page.evaluate(() => {
  const a = document.activeElement;
  if (!a) return null;
  if (a.labels && a.labels.length) return a.labels[0].textContent.trim();
  return (a.getAttribute('aria-label') || a.textContent || '').trim();
});

async function openDialog(page) {
  await page.getByRole('button', { name: 'Start a timer' }).click();
  const d = page.getByRole('dialog', { name: 'Start a timer' });
  await d.waitFor();
  return d;
}

test('a preset starts that timer at once and closes the dialog; the focus returns to the button', () =>
  withPage({ hash: '#/r/garlic-pasta', clock: true }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    const d = await openDialog(page);
    const presets = d.getByRole('group', { name: 'Presets' }).getByRole('button');
    assert.deepEqual((await presets.allTextContents()).map((t) => t.trim()),
      ['1 min', '3 min', '5 min', '10 min', '15 min', '20 min', '30 min', '45 min', '1 hour']);
    assert.equal(await focusedName(page), 'Minutes', 'on a desktop the focus is in Minutes, so "12, Enter" works');
    await d.getByRole('button', { name: '10 min', exact: true }).click();
    await d.waitFor({ state: 'detached' });
    assert.equal(await rows(page).count(), 1);
    assert.equal(await rows(page).locator('.timer-clock').textContent(), '10:00');
    // not tied to the recipe that is open
    assert.doesNotMatch(await rows(page).textContent(), /Garlic Pasta/);
    // the store labels an unnamed timer by its length (core/timers.js)
    assert.equal((await rows(page).locator('.timer-label').textContent()).trim(), '10 minutes');
    assert.equal(await focusedName(page), 'Start a timer');
    await page.clock.runFor(200);
    assert.equal(await page.locator('[data-announcer=polite]').textContent(), 'Timer started: 10 minutes.');
    await page.clock.runFor(60_000);
    assert.equal(await rows(page).locator('.timer-clock').textContent(), '9:00');
  }));

test('a time of your own with a name; Enter in a field starts it; a second timer is a second row', () =>
  withPage({ hash: '#/', clock: true }, async ({ page }) => {
    await page.locator('.recipe-card').first().waitFor();
    let d = await openDialog(page);
    await d.getByLabel('Minutes').fill('7');
    await d.getByLabel('Seconds').fill('30');
    await d.getByLabel('Name').fill('  Eggs ');
    await d.getByRole('button', { name: 'Start', exact: true }).click();
    await d.waitFor({ state: 'detached' });
    assert.equal(await rows(page).count(), 1);
    assert.equal((await rows(page).locator('.timer-label').textContent()).trim(), 'Eggs');
    assert.equal(await rows(page).locator('.timer-clock').textContent(), '7:30');
    await page.clock.runFor(200);
    assert.equal(await page.locator('[data-announcer=polite]').textContent(), 'Timer started: 7 minutes 30 seconds, Eggs.');
    // "12, Enter"
    d = await openDialog(page);
    await page.keyboard.type('12');
    await page.keyboard.press('Enter');
    await d.waitFor({ state: 'detached' });
    assert.equal(await rows(page).count(), 2);
    assert.equal(await rows(page).nth(1).locator('.timer-clock').textContent(), '12:00');
    // Enter in the name field does the same; a preset uses the name typed
    d = await openDialog(page);
    await d.getByLabel('Name').fill('Rice');
    await d.getByRole('button', { name: '20 min' }).click();
    await d.waitFor({ state: 'detached' });
    assert.equal(await rows(page).count(), 3);
    assert.equal((await rows(page).nth(2).locator('.timer-label').textContent()).trim(), 'Rice');
    d = await openDialog(page);
    await d.getByLabel('Seconds').fill('45');
    await d.getByLabel('Name').press('Enter');
    await d.waitFor({ state: 'detached' });
    assert.equal(await rows(page).count(), 4);
    assert.equal(await rows(page).nth(3).locator('.timer-clock').textContent(), '0:45');
  }));

test('90 minutes is 1:30:00; minutes and seconds above 59 are fine', () =>
  withPage({ hash: '#/', clock: true }, async ({ page }) => {
    await page.locator('.recipe-card').first().waitFor();
    const d = await openDialog(page);
    await d.getByLabel('Minutes').fill('90');
    await page.keyboard.press('Enter');
    await d.waitFor({ state: 'detached' });
    assert.equal(await rows(page).locator('.timer-clock').textContent(), '1:30:00');
  }));

test('errors: on the field, focused, gone when edited; nothing starts', () =>
  withPage({ hash: '#/', clock: true }, async ({ page }) => {
    await page.locator('.recipe-card').first().waitFor();
    const d = await openDialog(page);
    const start = d.getByRole('button', { name: 'Start', exact: true });
    const err = (label) => d.locator('.field', { has: page.getByLabel(label, { exact: true }) }).locator('.field-error');
    // nothing typed: no time
    await start.click();
    assert.equal((await err('Minutes').textContent()).trim(), 'Enter a time.');
    assert.equal(await d.getByLabel('Minutes').getAttribute('aria-invalid'), 'true');
    assert.equal(await focusedName(page), 'Minutes');
    await d.getByLabel('Minutes').fill('3');
    assert.equal(await err('Minutes').isVisible(), false, 'the error goes when the field is edited');
    assert.equal(await d.getByLabel('Minutes').getAttribute('aria-invalid'), null);
    // not a whole number
    await d.getByLabel('Seconds').fill('1.5');
    await start.click();
    assert.equal((await err('Seconds').textContent()).trim(), 'Whole numbers only.');
    assert.equal(await focusedName(page), 'Seconds');
    await d.getByLabel('Seconds').fill('-2');
    await page.keyboard.press('Enter');
    assert.equal((await err('Seconds').textContent()).trim(), 'Whole numbers only.');
    await d.getByLabel('Seconds').fill('');
    // more than 24 hours
    await d.getByLabel('Hours').fill('24');
    await start.click();
    assert.equal((await err('Hours').textContent()).trim(), 'At most 24 hours.');
    assert.equal(await focusedName(page), 'Hours');
    assert.equal(await d.isVisible(), true);
    assert.equal(await rows(page).count(), 0, 'nothing started while there was an error');
    // exactly 24 hours is fine
    await d.getByLabel('Minutes').fill('');
    await start.click();
    await d.waitFor({ state: 'detached' });
    assert.equal(await rows(page).locator('.timer-clock').textContent(), '24:00:00');
  }));

test('Cancel and Escape close without a timer', () =>
  withPage({ hash: '#/' }, async ({ page }) => {
    await page.locator('.recipe-card').first().waitFor();
    let d = await openDialog(page);
    await d.getByLabel('Minutes').fill('5');
    await d.getByRole('button', { name: 'Cancel' }).click();
    await d.waitFor({ state: 'detached' });
    assert.equal(await focusedName(page), 'Start a timer');
    d = await openDialog(page);
    await page.keyboard.press('Escape');
    await d.waitFor({ state: 'detached' });
    assert.equal(await rows(page).count(), 0);
  }));

test('phone: a bottom sheet, the first preset focused (no keyboard over the presets)', () =>
  withPage({ hash: '#/r/garlic-pasta', viewport: PHONE, context: { hasTouch: true, isMobile: true } }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    const d = await openDialog(page);
    assert.equal(await d.evaluate((x) => x.classList.contains('sheet') && x.classList.contains('sheet-bottom')), true);
    assert.equal(await focusedName(page), '1 min');
    // the presets are phone-sized targets, three to a row
    const boxes = await d.getByRole('group', { name: 'Presets' }).getByRole('button').evaluateAll((bs) => bs.map((b) => b.getBoundingClientRect().toJSON()));
    assert.ok(boxes.every((b) => b.height >= 44), 'presets are at least 44px high');
    assert.equal(new Set(boxes.slice(0, 3).map((b) => Math.round(b.top))).size, 1, 'three in the first row');
    await d.getByRole('button', { name: '3 min' }).click();
    await d.waitFor({ state: 'detached' });
    assert.equal(await rows(page).count(), 1);
  }));

test('a touch screen wider than a phone gets the dialog, with the first preset focused', () =>
  withPage({ hash: '#/', viewport: { width: 900, height: 700 }, context: { hasTouch: true, isMobile: true } }, async ({ page }) => {
    await page.locator('.recipe-card').first().waitFor();
    const d = await openDialog(page);
    assert.equal(await d.evaluate((x) => x.classList.contains('dialog')), true);
    assert.equal(await focusedName(page), '1 min');
  }));

test('the dialog is loaded on first use', () =>
  withPage({ hash: '#/' }, async ({ page }) => {
    const seen = [];
    page.on('request', (r) => { const p = new URL(r.url()).pathname; if (p.startsWith('/assets/')) seen.push(p); });
    await page.reload();
    await page.waitForFunction(() => document.documentElement.dataset.ready === 'true');
    await page.locator('.recipe-card').first().waitFor();
    assert.ok(!seen.some((p) => p.endsWith('/views/timer-new.js')), 'not loaded at start-up');
    await openDialog(page);
    assert.ok(seen.some((p) => p.endsWith('/views/timer-new.js')));
  }));

test('who has the button: a visitor of a public server does, the login wall of a private server does not', () =>
  withPage({ hash: '#/', clock: true }, async ({ page }) => {
    // logged out, public server
    await page.locator('.recipe-card').first().waitFor();
    const d = await openDialog(page);
    await d.getByRole('button', { name: '1 min', exact: true }).click();
    await d.waitFor({ state: 'detached' });
    assert.equal(await rows(page).count(), 1);
  }).then(() => withPage({ stub: { access: { preset: 'private' } } }, async ({ page }) => {
    await page.locator('.login-wall-note').waitFor();
    assert.equal(await page.getByRole('button', { name: 'Start a timer' }).count(), 0);
    await page.getByRole('button', { name: 'Menu', exact: true }).click();
    assert.equal(await page.getByRole('menuitem', { name: 'Start a timer' }).count(), 0);
  })).then(() => withPage({ stub: { access: { preset: 'private' } }, viewport: { width: 320, height: 640 } }, async ({ page }) => {
    await page.locator('.login-wall-note').waitFor();
    await page.getByRole('button', { name: 'Menu', exact: true }).click();
    await page.getByRole('menu', { name: 'Menu' }).waitFor();
    assert.equal(await page.getByRole('menuitem', { name: 'Start a timer' }).count(), 0, 'not in the menu at 320px either');
  })));
