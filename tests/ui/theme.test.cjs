'use strict';
// Colour themes (docs/UI_HANDBOOK.md): the boot script, core/themes.js and the Theme dialog.
// The theme is a choice of the browser: nothing about it is sent to the server.
const { test, after } = require('node:test');
const fs = require('node:fs');
const path = require('node:path');
const { withPage, closeBrowser, assert } = require('./lib/harness.cjs');
after(closeBrowser);

const ROOT = path.resolve(__dirname, '../..');
const KEY = 'simmer-theme';
const IDS = ['paprika', 'sage', 'saffron', 'blueberry', 'plum', 'charcoal'];

const attrs = (page) => page.evaluate(() => ({ palette: document.documentElement.getAttribute('data-palette'), theme: document.documentElement.getAttribute('data-theme') }));
const stored = (page, key = KEY) => page.evaluate((k) => JSON.parse(localStorage.getItem(k)), key);
const store = (page, v) => page.evaluate(([k, x]) => localStorage.setItem(k, typeof x === 'string' ? x : JSON.stringify(x)), [KEY, v]);
async function reload(page) {
  await page.reload();
  await page.waitForFunction(() => document.documentElement.dataset.ready === 'true');
}
// what was sent to the server besides reading and the login itself
const writes = (stub) => stub.log.filter((r) => r.method !== 'GET' && r.path !== '/api/login' && r.path !== '/api/logout');
// Theme is in the menu for everyone (it was a link in the footer for logged-out visitors)
async function openFromFooter(page) {
  await page.locator('#account .menu-button').click();
  await page.getByRole('menuitem', { name: 'Theme' }).click();
  const d = page.getByRole('dialog', { name: 'Theme' });
  await d.waitFor();
  return d;
}
async function openFromMenu(page) {
  await page.getByRole('button', { name: /^Menu, logged in as / }).click();
  await page.getByRole('menuitem', { name: 'Theme' }).click();
  const d = page.getByRole('dialog', { name: 'Theme' });
  await d.waitFor();
  return d;
}

test('static: the boot script is a classic script in <head> before every stylesheet, with the same ids as core/themes.js', () => {
  const html = fs.readFileSync(path.join(ROOT, 'static/index.html'), 'utf8');
  const head = html.slice(0, html.indexOf('</head>'));
  const boot = head.indexOf('<script src="/assets/js/theme-boot.js"></script>');
  assert.ok(boot > 0, 'the boot script is in <head>, synchronous (no async, defer or type="module")');
  assert.ok(boot < head.indexOf('rel="stylesheet"'), 'it comes before the first stylesheet');
  assert.ok(head.includes('<link rel="stylesheet" href="/assets/css/theme.css">'));
  const bootSrc = fs.readFileSync(path.join(ROOT, 'static/assets/js/theme-boot.js'), 'utf8');
  const list = bootSrc.match(/var palettes = \[([^\]]+)\]/)[1].match(/'([a-z-]+)'/g).map((x) => x.slice(1, -1));
  assert.deepEqual(list, IDS);
  const mod = fs.readFileSync(path.join(ROOT, 'static/assets/js/core/themes.js'), 'utf8');
  assert.deepEqual([...mod.matchAll(/\{ id: '([a-z-]+)', name: '[^']+', blurb:/g)].map((m) => m[1]), IDS);
});

test('boot: the stored choice is on <html> before the app runs (no flash), served as JavaScript under the CSP', () =>
  withPage({}, async ({ page, context }) => {
    const res = await context.request.get('/assets/js/theme-boot.js');
    assert.equal(res.status(), 200);
    assert.equal(res.headers()['content-type'], 'text/javascript; charset=utf-8');
    assert.equal(res.headers()['x-content-type-options'], 'nosniff');
    await store(page, { palette: 'plum', mode: 'dark' });
    // the app's module does nothing on this load: only the boot script can set the attributes
    await page.route('**/assets/js/main.js', (r) => r.fulfill({ status: 200, contentType: 'text/javascript; charset=utf-8', body: '' }));
    await page.addInitScript(() => {
      document.addEventListener('DOMContentLoaded', () => {
        const root = document.documentElement;
        window.__atDCL = { palette: root.getAttribute('data-palette'), theme: root.getAttribute('data-theme'), paper: getComputedStyle(root).getPropertyValue('--paper').trim(), scheme: getComputedStyle(root).colorScheme };
      });
    });
    await page.reload({ waitUntil: 'domcontentloaded' });
    const at = await page.evaluate(() => window.__atDCL);
    assert.equal(at.palette, 'plum');
    assert.equal(at.theme, 'dark');
    assert.equal(at.scheme, 'dark', 'the forced dark mode is in effect at the first paint');
    assert.equal(await page.evaluate(() => document.documentElement.dataset.ready), undefined, 'the app did not run');
    await page.unroute('**/assets/js/main.js');
    await reload(page);
    assert.deepEqual(await attrs(page), { palette: 'plum', theme: 'dark' });
  }));

test('anonymous: the footer opens the dialog; a choice applies at once, is stored, survives a reload; nothing is sent', () =>
  withPage({}, async ({ page, stub }) => {
    assert.equal(await page.getByRole('button', { name: /^Menu, logged in as / }).count(), 0, 'logged out');
    let d = await openFromFooter(page);
    const group = d.getByRole('group', { name: 'Colours' });
    assert.equal(await group.getByRole('radio').count(), 6);
    assert.deepEqual(await group.getByRole('radio').evaluateAll((rs) => rs.map((r) => [r.labels[0].querySelector('.theme-option-name').textContent.trim(), document.getElementById(r.getAttribute('aria-describedby')).textContent])),
      [['Paprika', 'Warm paper with a rust accent'], ['Sage', 'Soft green-grey paper with an herb-green accent'], ['Saffron', 'Cream with a golden amber accent'], ['Blueberry', 'Cool grey-white with a deep blue accent'], ['Plum', 'Pale blush with an aubergine accent'], ['Charcoal', 'Neutral greys with no tint']]);
    for (const t of ['Paprika', 'Sage', 'Saffron', 'Blueberry', 'Plum', 'Charcoal']) assert.equal(await group.getByRole('radio', { name: t, exact: true }).count(), 1, `${t} is the radio's whole name (the preview is hidden from it)`);
    // the whole card is the radio's target
    const box = await d.locator('.theme-option').nth(1).boundingBox();
    const rbox = await d.getByRole('radio', { name: 'Sage' }).boundingBox();
    assert.ok(Math.abs(rbox.width - (box.width - 2)) < 1.5 && Math.abs(rbox.height - (box.height - 2)) < 1.5, `radio ${rbox.width}x${rbox.height} covers the card ${box.width}x${box.height}`);
    assert.equal(await d.getByRole('radio', { name: 'Paprika' }).isChecked(), true);
    // each card previews its own palette
    assert.deepEqual(await d.locator('.theme-preview').evaluateAll((ns) => ns.map((n) => n.dataset.palette)), IDS);
    await d.getByRole('radio', { name: 'Sage', exact: true }).click();
    assert.deepEqual(await attrs(page), { palette: 'sage', theme: null });
    assert.deepEqual(await stored(page), { palette: 'sage', mode: 'auto' });
    const modes = d.getByRole('radiogroup', { name: 'Light or dark' });
    assert.deepEqual(await modes.getByRole('radio').allTextContents(), ['Match device', 'Light', 'Dark']);
    assert.equal(await modes.getByRole('radio', { name: 'Match device' }).getAttribute('aria-checked'), 'true');
    await modes.getByRole('radio', { name: 'Dark' }).click();
    assert.deepEqual(await attrs(page), { palette: 'sage', theme: 'dark' });
    assert.deepEqual(await stored(page), { palette: 'sage', mode: 'dark' });
    // the browser's theme colour follows the paper in use
    assert.equal(await page.evaluate(() => [...document.querySelectorAll('meta[name="theme-color"]')].every((m) => m.content === getComputedStyle(document.documentElement).getPropertyValue('--paper').trim())), true);
    assert.equal(await page.locator('meta[name="theme-color"]').first().getAttribute('content'), '#161a17', 'dark Sage paper');
    await d.getByRole('button', { name: 'Done' }).click();
    await d.waitFor({ state: 'detached' });
    await reload(page);
    assert.deepEqual(await attrs(page), { palette: 'sage', theme: 'dark' });
    d = await openFromFooter(page);
    assert.equal(await d.getByRole('radio', { name: 'Sage' }).isChecked(), true);
    assert.equal(await d.getByRole('radio', { name: 'Dark' }).getAttribute('aria-checked'), 'true');
    assert.deepEqual(writes(stub).map((r) => `${r.method} ${r.path}`), [], 'the choice stays in this browser');
  }));

test('keyboard: arrows choose palettes and modes, Done and Escape close, focus returns to the control that opened it', () =>
  withPage({}, async ({ page }) => {
    // by keyboard: the menu button, then "Theme" by its first letter
    const openByKeys = async () => {
      await page.keyboard.press('Enter');
      await page.getByRole('menu', { name: 'Menu' }).waitFor();
      await page.keyboard.press('t');
      await page.keyboard.press('Enter');
    };
    const menuBtn = page.locator('#account .menu-button');
    await menuBtn.waitFor();
    await menuBtn.focus();
    await openByKeys();
    const d = page.getByRole('dialog', { name: 'Theme' });
    await d.waitFor();
    const focused = () => page.evaluate(() => { const a = document.activeElement; return a.type === 'radio' && a.name ? 'palette:' + a.value : (a.getAttribute('role') || a.tagName) + ':' + a.textContent.trim(); });
    assert.equal(await focused(), 'palette:paprika', 'focus starts on the chosen palette');
    // the focused card shows a focus ring
    assert.notEqual(await d.locator('.theme-option').first().evaluate((n) => getComputedStyle(n).outlineStyle), 'none');
    await page.keyboard.press('ArrowRight');
    assert.equal(await focused(), 'palette:sage');
    assert.equal((await attrs(page)).palette, 'sage');
    await page.keyboard.press('ArrowDown');
    assert.equal((await attrs(page)).palette, 'saffron');
    await page.keyboard.press('ArrowLeft');
    await page.keyboard.press('ArrowLeft');
    await page.keyboard.press('ArrowLeft');
    assert.equal((await attrs(page)).palette, 'charcoal', 'arrows wrap');
    await page.keyboard.press('Tab');
    assert.equal(await focused(), 'radio:Match device', 'Tab goes on to the mode switch (one stop for the palettes)');
    await page.keyboard.press('ArrowRight');
    assert.deepEqual(await attrs(page), { palette: 'charcoal', theme: 'light' });
    await page.keyboard.press('Tab');
    assert.equal(await focused(), 'BUTTON:Done');
    await page.keyboard.press('Enter');
    await d.waitFor({ state: 'detached' });
    assert.equal(await page.evaluate(() => document.activeElement.classList.contains('menu-button')), true);
    assert.deepEqual(await stored(page), { palette: 'charcoal', mode: 'light' });
    // Escape closes too, keeping the choice
    await openByKeys();
    await d.waitFor();
    await page.keyboard.press('ArrowRight');
    await page.keyboard.press('Escape');
    await d.waitFor({ state: 'detached' });
    assert.equal(await page.evaluate(() => document.activeElement.classList.contains('menu-button')), true);
    assert.deepEqual(await stored(page), { palette: 'paprika', mode: 'light' });
  }));

test('logged in: the menu opens it; the choice is kept by this browser and nothing is sent; focus returns to the menu button', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    const d = await openFromMenu(page);
    await d.getByRole('radio', { name: 'Plum', exact: true }).click();
    await d.getByRole('radio', { name: 'Dark' }).click();
    assert.deepEqual(await attrs(page), { palette: 'plum', theme: 'dark' });
    assert.deepEqual(await stored(page), { palette: 'plum', mode: 'dark' });
    assert.equal(await d.locator('.banner').count(), 0);
    await page.keyboard.press('Escape');
    await d.waitFor({ state: 'detached' });
    assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Menu, logged in as alice');
    // the footer has no Theme control
    assert.equal(await page.locator('#footer').getByRole('button', { name: 'Theme' }).count(), 0);
    await reload(page);
    assert.deepEqual(await attrs(page), { palette: 'plum', theme: 'dark' });
    assert.deepEqual(writes(stub).map((r) => `${r.method} ${r.path}`), [], 'the theme is not saved to the account');
  }));

test('logging in and out leaves this browser\'s theme alone', () =>
  withPage({ hash: '#/login' }, async ({ page, stub }) => {
    await store(page, { palette: 'sage', mode: 'light' });
    await reload(page);
    assert.deepEqual(await attrs(page), { palette: 'sage', theme: 'light' });
    await page.getByLabel('User name').fill('alice');
    await page.getByLabel('Password').fill('pw');
    await page.getByRole('button', { name: 'Log in' }).click();
    const menu = page.getByRole('button', { name: 'Menu, logged in as alice' });
    await menu.waitFor();
    assert.deepEqual(await attrs(page), { palette: 'sage', theme: 'light' });
    assert.deepEqual(await stored(page), { palette: 'sage', mode: 'light' });
    await menu.click();
    await page.getByRole('menuitem', { name: 'Log out' }).click();
    await page.getByRole('button', { name: 'Menu', exact: true }).waitFor();
    assert.deepEqual(await attrs(page), { palette: 'sage', theme: 'light' });
    assert.deepEqual(await stored(page), { palette: 'sage', mode: 'light' });
    await reload(page);
    assert.deepEqual(await attrs(page), { palette: 'sage', theme: 'light' });
    assert.deepEqual(writes(stub).map((r) => `${r.method} ${r.path}`), []);
  }));
