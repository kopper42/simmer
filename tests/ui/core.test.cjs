'use strict';
// The core modules: router (titles, auth guard, aliases, slow responses, focus, scroll, leave()),
// ui (dialog, sheet, confirm, menu, toast, segmented, chip input), cooktext and render.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
after(closeBrowser);

// ---- router -------------------------------------------------------------------------------

test('router: pages that need a login redirect to #/login with next, replacing the entry', () =>
  withPage({}, async ({ page }) => {
    for (const [hash, next] of [['#/new', '%23%2Fnew'], ['#/r/bread/edit', '%23%2Fr%2Fbread%2Fedit'], ['#/new/url', '%23%2Fnew%2Furl'], ['#/new/type', '%23%2Fnew%2Ftype']]) {
      await page.evaluate((h) => { location.hash = h; }, hash);
      await page.waitForFunction((n) => location.hash === '#/login?next=' + n, next);
      await page.getByRole('heading', { name: 'Log in', level: 1 }).waitFor();
      // Back does not land on the redirecting page again: it goes to the page before
      const before = await page.evaluate(() => history.length);
      await page.goBack();
      await page.waitForFunction((n) => location.hash !== '#/login?next=' + n, next);
      assert.ok(await page.evaluate(() => history.length) === before);
      assert.notEqual(await page.evaluate(() => location.hash), hash);
      await page.goForward();
      await page.waitForFunction((n) => location.hash === '#/login?next=' + n, next);
    }
  }));

test('router: a slow response for a page the user already left does not overwrite the current page', () =>
  withPage({}, async ({ page, stub }) => {
    let release;
    const gate = new Promise((r) => { release = r; });
    const orig = stub.route.bind(stub);
    stub.route = async (method, u, ...rest) => {
      if (u.pathname === '/api/recipes/bread') await gate;
      return orig(method, u, ...rest);
    };
    await page.evaluate(() => { location.hash = '#/r/bread'; });
    await waitForRequests(stub, 'GET', '/api/recipes/bread');
    await page.evaluate(() => { location.hash = '#/r/garlic-pasta'; });
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    release();
    await page.waitForTimeout(200);
    assert.equal(await page.locator('main h1').textContent(), 'Garlic Pasta');
    assert.equal(await page.title(), 'Garlic Pasta · Simmer');
  }));

test('router: focus moves to the new page heading; Back restores the scroll position', () =>
  withPage({ viewport: { width: 1280, height: 600 } }, async ({ page }) => {
    await page.evaluate(() => { location.hash = '#/styleguide'; });
    await page.getByRole('heading', { name: 'Style guide', level: 1 }).waitFor();
    assert.equal(await page.evaluate(() => document.activeElement.tagName), 'H1');
    await page.evaluate(() => window.scrollTo(0, 1500));
    await page.waitForTimeout(150);
    await page.evaluate(() => { location.hash = '#/r/bread'; });
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    assert.equal(await page.evaluate(() => window.scrollY), 0, 'a new page starts at the top');
    assert.equal(await page.evaluate(() => document.activeElement.textContent), 'Bread');
    await page.goBack();
    await page.getByRole('heading', { name: 'Style guide', level: 1 }).waitFor();
    await page.waitForFunction(() => Math.abs(window.scrollY - 1500) < 2);
  }));

test('router: a view that throws shows an error banner, not a blank page', () =>
  withPage({ allowConsole: [/view exploded/] }, async ({ page }) => {
    await page.route('**/assets/js/views/styleguide.js', (r) => r.fulfill({
      contentType: 'text/javascript',
      body: 'export async function show() { throw new Error("view exploded"); }',
    }));
    await page.evaluate(() => { location.hash = '#/styleguide'; });
    const b = page.locator('main .banner[role=alert]');
    await b.waitFor();
    assert.match(await b.textContent(), /Something went wrong showing this page/);
  }));

// ---- ui components ----------------------------------------------------------------------------

test('toasts: polite region, dismiss button, at most three, they go away by themselves', () =>
  withPage({ clock: true }, async ({ page }) => {
    await page.locator('#account:not([data-user]) .menu-button').waitFor();
    const region = page.locator('#toasts');
    assert.equal(await region.getAttribute('role'), 'status');
    assert.equal(await region.getAttribute('aria-live'), 'polite');
    await page.evaluate(async () => {
      const ui = await import('/assets/js/core/ui.js');
      for (const n of [1, 2, 3, 4]) ui.toast(`Saved ${n}.`);
    });
    assert.deepEqual(await region.locator('.toast-msg').allTextContents(), ['Saved 2.', 'Saved 3.', 'Saved 4.']);
    await region.locator('.toast').nth(0).getByRole('button', { name: 'Dismiss' }).click();
    assert.equal(await region.locator('.toast').count(), 2);
    await page.mouse.move(5, 5); // hovering a toast keeps it
    await page.clock.runFor(5_100);
    assert.equal(await region.locator('.toast').count(), 0);
    // an action toast
    await page.evaluate(async () => {
      const ui = await import('/assets/js/core/ui.js');
      ui.toast('Recipe deleted.', { action: { label: 'Undo', onClick: () => { window.__undo = true; } } });
    });
    await region.getByRole('button', { name: 'Undo' }).click();
    assert.equal(await page.evaluate(() => window.__undo), true);
    assert.equal(await region.locator('.toast').count(), 0);
  }));

test('el() refuses inline styles and string handlers (CSP-safe by construction)', () =>
  withPage({}, async ({ page }) => {
    const r = await page.evaluate(async () => {
      const { el } = await import('/assets/js/core/dom.js');
      const out = [];
      try { el('div', { style: 'color:red' }); out.push('style allowed'); } catch { out.push('style refused'); }
      try { el('div', { onclick: 'alert(1)' }); out.push('string handler allowed'); } catch { out.push('string handler refused'); }
      const d = el('div', { title: '<b>x</b>' }, '<img src=x onerror=alert(1)>');
      out.push(d.children.length, d.textContent);
      return out;
    });
    assert.deepEqual(r, ['style refused', 'string handler refused', 0, '<img src=x onerror=alert(1)>']);
  }));

// ---- wait-time estimate (core/eta.js) ---------------------------------------------------------

test('eta: one plain sentence from the learned wait, or null without one', () =>
  withPage({}, async ({ page }) => {
    const r = await page.evaluate(async () => {
      const { etaText } = await import('/assets/js/core/eta.js');
      const e = (x) => etaText({ state: 'warm', busy: false, upper_secs: null, ...x });
      return [
        etaText(null), e({ typical_secs: null }), e({ typical_secs: 18, upper_secs: 90 }), e({ typical_secs: 3 }),
        e({ typical_secs: 61, upper_secs: 80 }), e({ typical_secs: 80, upper_secs: 190 }), e({ typical_secs: 20, upper_secs: 24 }),
        e({ state: 'cold', typical_secs: 45, upper_secs: 100 }), e({ busy: true, typical_secs: 30 }),
      ];
    });
    assert.deepEqual(r, [
      null, null,
      'Usually about 20 seconds, sometimes up to 1½ minutes.',
      'Usually about 5 seconds.',
      'Usually about 1 minute.',
      'Usually about 1½ minutes, sometimes up to 3 minutes.',
      'Usually about 20 seconds.',
      'The model has been idle, so the first answer is slower: usually about 45 seconds, sometimes up to 1½ minutes.',
      'Another request is running first. Usually about 30 seconds.',
    ]);
  }));

// ---- cooktext and render -------------------------------------------------------------------

test('cooktext: header patching (block lists, cleared fields, quoting, no header, body ">>" warning)', () =>
  withPage({}, async ({ page }) => {
    const r = await page.evaluate(async () => {
      const { patchCookSource, splitCook } = await import('/assets/js/core/cooktext.js');
      const src1 = '---\ntitle: A\ntags:\n  - x\n  - y\nauthor: Me\nnotes: |\n  keep\n  this\n---\n\nStep @a{1}.\n';
      const src2 = 'Just @eggs{2}.\n';
      const src3 = '>> title: B\n\nStep.\n\n>> tags: hidden\n';
      const src4 = '>> title: B\n\n>> tags: old\nStep.\n';
      const p1 = patchCookSource(src1, splitCook(src1), { tags: ['x', 'z'], source: '', title: 'A: the "best"' });
      const p2 = patchCookSource(src2, splitCook(src2), { title: 'Eggs' });
      const p2none = patchCookSource(src2, splitCook(src2), {});
      const p3 = patchCookSource(src3, splitCook(src3), { tags: ['a'] });
      const p4 = patchCookSource(src4, splitCook(src4), { tags: ['a'] });
      return { p1: p1.text, p1line: p1.bodyLine, p2: p2.text, p2none: p2none.text, p3: p3.text, w3: p3.warnings, p4: p4.text, w4: p4.warnings };
    });
    // `author` is its own key: clearing the source leaves it
    assert.equal(r.p1, '---\ntitle: "A: the \\"best\\""\ntags:\n  - x\n  - z\nauthor: Me\nnotes: |\n  keep\n  this\n---\n\nStep @a{1}.\n');
    assert.equal(r.p1line, 11);
    assert.equal(r.p2, '---\ntitle: Eggs\n---\n\nJust @eggs{2}.\n');
    assert.equal(r.p2none, 'Just @eggs{2}.\n');
    assert.equal(r.p3, '>> title: B\n>> tags: a\n\nStep.\n\n>> tags: hidden\n');
    assert.match(r.w3[0], /also sets tags in a ">>" line/);
    // leading ">>" lines separated by blank lines are all header lines
    assert.equal(r.p4, '>> title: B\n\n>> tags: a\nStep.\n');
    assert.deepEqual(r.w4, []);
  }));

test('cooktext: splitHeader reads front matter and ">>" lines', () =>
  withPage({}, async ({ page }) => {
    const r = await page.evaluate(async () => {
      const { splitHeader, headerEntries } = await import('/assets/js/core/cooktext.js');
      const a = splitHeader('---\ntitle: A\nservings: 4\n---\n\nStep.\n');
      const b = splitHeader('>> title: B\n>> tags: x, y\n\nStep @salt{1%tsp}.\n');
      const c = splitHeader('Step.\r\n');
      return { a, b, c, servings: headerEntries(a.kind, a.head, ['servings']).map((e) => e.value) };
    });
    assert.deepEqual(r.a, { kind: 'yaml', head: ['title: A', 'servings: 4'], sep: '\n', body: 'Step.\n', bom: '' });
    assert.equal(r.b.kind, 'legacy');
    assert.equal(r.b.body, 'Step @salt{1%tsp}.\n');
    assert.deepEqual(r.c, { kind: 'none', head: [], sep: '', body: 'Step.\n', bom: '' });
    assert.deepEqual(r.servings, ['4']);
  }));
