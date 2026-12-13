'use strict';
// "Open on phone" (the menu; js/views/share.js): a QR code of the page it is opened on (a recipe
// or a shopping list, with a switch to the home page) or of the home page, and the label it prints.
const { test, after } = require('node:test');
const { withPage, closeBrowser, assert } = require('./lib/harness.cjs');
const { ON, SAMPLE } = require('./lib/stub-shopping.cjs');
after(closeBrowser);

const PHONE = { width: 360, height: 740 };
const NETWORK = 'Your phone needs access to the same network or VPN as this server.';
const PRINTER = 'Select your label printer and paper size, and turn off headers and footers. The code prints 30 mm wide at 100% scale.';
const HOME_LEAD = 'Scan this code with your phone’s camera to open Simmer there.';
const HOME_LABEL = 'Or print it as a label. Post it in the kitchen, so anyone at home can scan their way to the recipes.';

async function openDialog(page) {
  await page.getByRole('button', { name: /^Menu/ }).click();
  await page.getByRole('menu', { name: 'Menu' }).getByRole('menuitem', { name: 'Open on phone' }).click();
  const d = page.getByRole('dialog', { name: 'Open on your phone' });
  await d.waitFor();
  return d;
}

/** What the dialog shows, top to bottom. */
const shown = (d) => d.evaluate((n) => ({
  options: [...n.querySelectorAll('[role="radio"]')].map((b) => (b.getAttribute('aria-checked') === 'true' ? '*' : '') + b.textContent),
  lead: n.querySelector('.share-lead').textContent,
  code: n.querySelector('.share-label svg.share-qr').getAttribute('aria-label'),
  codes: n.querySelectorAll('svg.share-qr').length,
  drawing: n.querySelector('.share-label svg.share-qr path').getAttribute('d'),
  name: n.querySelector('.share-label .share-name').textContent,
  nameVisible: n.querySelector('.share-label .share-name').getClientRects().length > 0,
  href: n.querySelector('a.share-url').href,
  address: n.querySelector('a.share-url').textContent,
  rest: [...n.querySelectorAll('.dialog-body > p.small')].map((p) => p.textContent),
  rule: n.querySelectorAll('.dialog-body > hr').length,
  buttons: [...n.querySelectorAll('.dialog-foot button')].map((b) => b.textContent.trim()),
}));

test('the menu item is "Open on phone" with a phone icon; anywhere but a recipe or a list the dialog shows the home page and no switch', () =>
  withPage({ hash: '#/?q=pasta', allowHttp: [404] }, async ({ page, stub }) => {
    await page.locator('.recipe-card').first().waitFor();
    await page.getByRole('button', { name: /^Menu/ }).click();
    const item = page.getByRole('menu', { name: 'Menu' }).getByRole('menuitem', { name: 'Open on phone' });
    assert.equal(await item.locator('svg.icon rect').count(), 1, 'the phone icon');
    assert.equal(await page.getByRole('menuitem', { name: 'QR code' }).count(), 0);
    await page.keyboard.press('Escape');
    for (const hash of ['#/?q=pasta', '#/library', '#/r/nope']) {
      await page.evaluate((h) => { location.hash = h; }, hash);
      await page.locator(hash === '#/r/nope' ? '.banner-error' : 'main h1').first().waitFor();
      const d = await openDialog(page);
      const s = await shown(d);
      assert.deepEqual(s.options, [], `${hash}: no switch`);
      assert.equal(await d.getByRole('radiogroup').count(), 0);
      assert.equal(s.lead, HOME_LEAD);
      assert.equal(s.code, 'QR code linking to the Simmer home page');
      assert.equal(s.codes, 1);
      assert.equal(s.name, 'Simmer');
      assert.equal(s.nameVisible, true, 'the name under the code is on screen too');
      assert.equal(s.href, stub.url + '/', 'the home page, not the filters of the address bar');
      assert.equal(s.address, stub.url + '/');
      assert.deepEqual(s.rest, [NETWORK, HOME_LABEL, PRINTER]);
      assert.equal(s.rule, 1);
      assert.deepEqual(s.buttons, ['Print label']);
      await page.keyboard.press('Escape');
      await d.waitFor({ state: 'detached' });
    }
  }));

test('on a recipe: "This recipe" is chosen, the code is the recipe’s own address with its title; "Home page" changes everything in place and back', () =>
  withPage({ hash: '#/r/garlic-pasta' }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    const d = await openDialog(page);
    const recipe = await shown(d);
    // the recipe's lasting address (by its id), as on the printed recipe
    const own = stub.url + '/#/r/' + stub.resolve('garlic-pasta').id;
    assert.deepEqual(recipe.options, ['*This recipe', 'Home page']);
    assert.equal(recipe.lead, 'Scan this code with your phone’s camera to open this recipe there.');
    assert.equal(recipe.code, 'QR code linking to the recipe “Garlic Pasta”');
    assert.equal(recipe.name, 'Garlic Pasta');
    assert.equal(recipe.nameVisible, true);
    assert.equal(recipe.href, own);
    assert.equal(recipe.address, own);
    assert.deepEqual(recipe.rest, [NETWORK, 'Or print it as a label. Stick it on the freezer container, the jar or the appliance this recipe belongs to.', PRINTER]);
    assert.deepEqual(recipe.buttons, ['Print label']);
    // the switch: a radio group with a name, the chosen option focused when the dialog opens
    const group = d.getByRole('radiogroup', { name: 'What the code opens' });
    assert.equal(await group.getByRole('radio').count(), 2);
    assert.equal(await page.evaluate(() => document.activeElement.textContent), 'This recipe');
    // by keyboard: the arrow keys move and choose, Tab leaves the group
    await page.keyboard.press('ArrowRight');
    assert.equal(await page.evaluate(() => document.activeElement.textContent), 'Home page');
    const home = await shown(d);
    assert.deepEqual(home.options, ['This recipe', '*Home page']);
    assert.equal(home.lead, HOME_LEAD);
    assert.equal(home.code, 'QR code linking to the Simmer home page');
    assert.equal(home.codes, 1, 'one code, replaced in place');
    assert.notEqual(home.drawing, recipe.drawing, 'another code');
    assert.equal(home.name, 'Simmer');
    assert.equal(home.href, stub.url + '/');
    assert.equal(home.address, stub.url + '/');
    assert.deepEqual(home.rest, [NETWORK, HOME_LABEL, PRINTER]);
    await page.keyboard.press('Tab');
    assert.equal(await page.evaluate(() => document.activeElement.className), 'share-url', 'one Tab stop for the switch');
    await page.keyboard.press('Shift+Tab');
    await page.keyboard.press('ArrowLeft');
    assert.deepEqual(await shown(d), recipe, 'back to the recipe');
    // by pointer
    await group.getByRole('radio', { name: 'Home page' }).click();
    assert.equal((await shown(d)).name, 'Simmer');
    await group.getByRole('radio', { name: 'This recipe' }).click();
    assert.deepEqual(await shown(d), recipe);
    // Escape closes it and the focus returns to the menu button; the next page starts again
    await page.keyboard.press('Escape');
    await d.waitFor({ state: 'detached' });
    await page.evaluate(() => { location.hash = '#/r/bread'; });
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    const bread = await shown(await openDialog(page));
    assert.deepEqual(bread.options, ['*This recipe', 'Home page']);
    assert.equal(bread.name, 'Bread');
    assert.equal(bread.href, stub.url + '/#/r/' + stub.resolve('bread').id);
  }));

test('on a shopping list: "This list" with the list’s name; the default list’s code opens that same list; staples and aisles get the home page', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: { shopping: ON, shoppingSeed: { ...SAMPLE, lists: [...SAMPLE.lists, { id: 'party', name: 'Party' }] } } }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Groceries', level: 1 }).waitFor();
    let d = await openDialog(page);
    const list = await shown(d);
    assert.deepEqual(list.options, ['*This list', 'Home page']);
    assert.equal(list.lead, 'Scan this code with your phone’s camera to take this list with you.');
    assert.equal(list.code, 'QR code linking to the shopping list “Groceries”');
    assert.equal(list.name, 'Groceries');
    assert.equal(list.href, stub.url + '/#/shopping/groceries', 'the list by its id, so it stays this list when the default changes');
    assert.equal(list.address, list.href);
    assert.deepEqual(list.rest, [NETWORK, 'Or print it as a label. Stick it on the fridge or the pantry door, where you notice what has run out.', PRINTER]);
    await d.getByRole('radio', { name: 'Home page' }).click();
    const home = await shown(d);
    assert.equal(home.name, 'Simmer');
    assert.equal(home.href, stub.url + '/');
    assert.deepEqual(home.rest, [NETWORK, HOME_LABEL, PRINTER]);
    await d.getByRole('radio', { name: 'This list' }).click();
    assert.deepEqual(await shown(d), list);
    await page.keyboard.press('Escape');
    await d.waitFor({ state: 'detached' });
    // the address the code holds opens the list
    await page.goto(list.href);
    await page.getByRole('heading', { name: 'Groceries', level: 1 }).waitFor();
    // another list
    await page.evaluate(() => { location.hash = '#/shopping/party'; });
    await page.getByRole('heading', { name: 'Party', level: 1 }).waitFor();
    d = await openDialog(page);
    const party = await shown(d);
    assert.deepEqual(party.options, ['*This list', 'Home page']);
    assert.equal(party.name, 'Party');
    assert.equal(party.href, stub.url + '/#/shopping/party');
    await page.keyboard.press('Escape');
    await d.waitFor({ state: 'detached' });
    // staples, aisles and foods are not a list
    for (const section of ['staples', 'aisles', 'foods']) {
      await page.evaluate((h) => { location.hash = h; }, '#/shopping/' + section);
      await page.waitForFunction((s) => document.documentElement.dataset.route === 'shopping-staples' && location.hash === '#/shopping/' + s && !!document.querySelector('main h1'), section);
      d = await openDialog(page);
      const s = await shown(d);
      assert.deepEqual(s.options, [], `${section}: no switch`);
      assert.equal(s.name, 'Simmer');
      assert.equal(s.href, stub.url + '/');
      await page.keyboard.press('Escape');
      await d.waitFor({ state: 'detached' });
    }
  }));

const MM = 96 / 25.4;
/** In print: what is laid out, and the sizes of the label. */
const paper = (page) => page.evaluate(() => {
  const box = (n) => { const r = n.getBoundingClientRect(); return { w: r.width, h: r.height, left: r.left, right: r.right, top: r.top, bottom: r.bottom }; };
  const laidOut = (n) => n.getClientRects().length > 0;
  const dlg = document.querySelector('dialog.share-dialog');
  const name = dlg.querySelector('.share-name');
  return {
    body: [...document.body.children].filter(laidOut).map((n) => n.tagName + '.' + n.className),
    inDialog: [...dlg.querySelectorAll('.dialog-head, .dialog-foot, .dialog-body > *')].filter(laidOut).map((n) => n.className),
    recipeCodes: [...document.querySelectorAll('.recipe-print-links, .print-qr')].filter(laidOut).length,
    dialog: box(dlg), label: box(dlg.querySelector('.share-label')), code: box(dlg.querySelector('.share-qr')), name: box(name),
    nameText: name.textContent, nameColor: getComputedStyle(name).color, nameOverflows: name.scrollWidth > name.clientWidth,
    lineHeight: parseFloat(getComputedStyle(name).lineHeight),
    scrollWidth: document.documentElement.scrollWidth,
  };
});

test('print label: only the code, 30 mm wide, with its name under it; on a recipe page nothing of the recipe prints, and a long title wraps inside the label', () =>
  withPage({ hash: '#/', colorScheme: 'dark' }, async ({ page, stub }) => {
    await page.locator('.recipe-card').first().waitFor();
    const LONG = 'Grandmother’s slow-cooked Sunday beef and barley stew with extraordinarily-long-hyphenated-dumplings';
    stub.resolve('garlic-pasta').title = LONG;
    await page.evaluate(() => { location.hash = '#/r/garlic-pasta'; });
    await page.getByRole('heading', { name: LONG, level: 1 }).waitFor();
    // the recipe's own printed codes are in the page, as when it is printed by itself
    await page.waitForFunction(() => document.querySelectorAll('.recipe-print-links svg.print-qr').length === 1);
    const d = await openDialog(page);
    await page.evaluate(() => { window.__printed = 0; window.print = () => { window.__printed += 1; }; });
    await d.getByRole('button', { name: 'Print label' }).click();
    assert.equal(await page.evaluate(() => window.__printed), 1, 'Print label opens the print dialog');

    await page.emulateMedia({ media: 'print' });
    let p = await paper(page);
    assert.deepEqual(p.body, ['DIALOG.dialog share-dialog'], 'only the dialog is printed');
    assert.deepEqual(p.inDialog, ['share-label'], 'of the dialog only the label: no title, switch, address, hints or button');
    assert.equal(p.recipeCodes, 0, 'the recipe page’s own print layout and codes are not mixed in');
    const near = (a, b, what) => assert.ok(Math.abs(a - b) < 0.6, `${what}: ${a} is not ${b}`);
    near(p.code.w, 30 * MM, 'the code is 30 mm wide');
    near(p.code.h, 30 * MM, 'and square');
    near(p.label.w, 30 * MM, 'the label is as wide as the code');
    near(p.dialog.w, 30 * MM, 'nothing widens the label');
    assert.equal(p.dialog.left, 0);
    assert.equal(p.dialog.top, 0);
    assert.equal(p.nameText, LONG);
    assert.ok(p.name.top >= p.code.bottom - 0.5, 'the name is under the code');
    assert.ok(p.name.left >= p.label.left - 0.5 && p.name.right <= p.label.right + 0.5, 'the name stays inside the 30 mm');
    assert.equal(p.nameOverflows, false, 'no part of the title is cut off');
    assert.ok(p.name.h > 3 * p.lineHeight, 'the long title wraps over several lines');
    assert.ok(p.scrollWidth <= Math.ceil(30 * MM) + 1 || p.scrollWidth <= 1280, 'the paper is not widened');
    assert.equal(p.nameColor, 'rgb(0, 0, 0)', 'black on white in the dark theme too');

    // the home page from the same dialog: its name on the label
    await page.emulateMedia({ media: 'screen' });
    await d.getByRole('radio', { name: 'Home page' }).click();
    await page.emulateMedia({ media: 'print' });
    p = await paper(page);
    assert.deepEqual(p.body, ['DIALOG.dialog share-dialog']);
    assert.deepEqual(p.inDialog, ['share-label']);
    assert.equal(p.nameText, 'Simmer');
    near(p.code.w, 30 * MM, 'the code is 30 mm wide');
    assert.ok(p.name.h < 2 * p.lineHeight, 'one line');

    // with the dialog closed the recipe prints as itself again
    await page.emulateMedia({ media: 'screen' });
    await page.keyboard.press('Escape');
    await d.waitFor({ state: 'detached' });
    await page.emulateMedia({ media: 'print' });
    assert.equal(await page.locator('.recipe-print-links').isVisible(), true);
    assert.equal(await page.locator('main h1').isVisible(), true);
  }));

test('print label on a shopping list: the list’s name under the code, nothing of the list', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: { shopping: ON, shoppingSeed: SAMPLE } }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Groceries', level: 1 }).waitFor();
    await openDialog(page);
    await page.emulateMedia({ media: 'print' });
    const p = await paper(page);
    assert.deepEqual(p.body, ['DIALOG.dialog share-dialog']);
    assert.deepEqual(p.inDialog, ['share-label']);
    assert.equal(p.nameText, 'Groceries');
    assert.ok(Math.abs(p.code.w - 30 * MM) < 0.6);
  }));

test('phone: the dialog fits the screen, the switch spans it, and a long title wraps under the code', () =>
  withPage({ hash: '#/', viewport: PHONE }, async ({ page, stub }) => {
    await page.locator('.recipe-card').first().waitFor();
    const LONG = 'Grandmother’s slow-cooked Sunday beef and barley stew with extraordinarily-long-hyphenated-dumplings';
    stub.resolve('garlic-pasta').title = LONG;
    await page.evaluate(() => { location.hash = '#/r/garlic-pasta'; });
    await page.getByRole('heading', { name: LONG, level: 1 }).waitFor();
    const d = await openDialog(page);
    await d.evaluate((n) => Promise.all(n.getAnimations().map((a) => a.finished))); // sizes after it has popped in
    const m = await d.evaluate((n) => {
      const r = (s) => n.querySelector(s).getBoundingClientRect();
      const body = n.querySelector('.dialog-body');
      return { dialog: n.getBoundingClientRect().toJSON(), sw: r('.share-switch').toJSON(), radios: [...n.querySelectorAll('[role="radio"]')].map((b) => b.getBoundingClientRect().toJSON()),
        lead: r('.share-lead').toJSON(), code: r('.share-qr').toJSON(), name: r('.share-name').toJSON(), bodyW: body.clientWidth, bodyScrollW: body.scrollWidth, vw: innerWidth, vh: innerHeight };
    });
    assert.ok(m.dialog.left >= 0 && m.dialog.right <= m.vw && m.dialog.bottom <= m.vh, 'inside the screen');
    assert.ok(m.bodyScrollW <= m.bodyW, 'nothing scrolls sideways');
    assert.ok(Math.abs(m.sw.width - m.lead.width) < 1, 'the switch spans the dialog, as wide as the text under it');
    assert.ok(Math.abs(m.radios[0].width - m.radios[1].width) < 1, 'two equal halves');
    assert.ok(m.radios.every((b) => b.height >= 40), 'tap targets');
    assert.ok(m.name.left >= m.code.left - 0.5 && m.name.right <= m.code.right + 0.5, 'the title wraps within the width of the code');
    assert.ok(Math.abs(m.code.width - m.code.height) < 0.5, 'the code is square');
  }));
