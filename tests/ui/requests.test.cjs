'use strict';
// How the page talks to the server (core/api.js "shared GETs", plan 3.2): identical GETs that run
// at the same time are sent once, per auth generation; cancelling is per caller; Home's search and
// the editor's preview cancel what nobody waits for any more; the preview is not asked for while it
// is not on screen; the browser revalidates the index endpoints with their ETags (304); GET
// /api/version is kept for the page's lifetime. Also the picture loading hints and the recipe
// page's layout observers, which leave() lets go.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { PIC } = require('./lib/stub-server.cjs');
after(closeBrowser);

const PASTA = '4380bdd6-9afa-53d0-b469-947a22366a98';
const PHONE = { width: 390, height: 800 };
const count = (stub, method, path) => stub.log.filter((r) => r.method === method && r.path === path).length;
/** Hold the browser's requests matching `match` until `release()`; returns { release, held }. */
async function hold(page, match) {
  let release;
  const gate = new Promise((r) => { release = r; });
  const held = [], bodies = [];
  await page.route(match, async (route) => {
    held.push(route.request().url());
    bodies.push(route.request().postData());
    await gate;
    try { await route.continue(); } catch { /* the page gave up on it */ }
  });
  return { release: () => release(), held, bodies };
}
/** Requests the browser aborted (AbortController), by path. */
function abortedLog(page) {
  const out = [];
  page.on('requestfailed', (r) => { if (/ERR_ABORTED/.test(r.failure()?.errorText || '')) out.push(new URL(r.url()).pathname + new URL(r.url()).search); });
  return out;
}
const settle = (page) => page.waitForLoadState('networkidle').then(() => page.waitForTimeout(150));

// ---- shared requests ----------------------------------------------------------------------------

test('boot: the tag and category lists are asked for once, though main.js and Home both want them', () =>
  withPage({ login: 'alice', stub: { pictures: true, tagGroups: [{ name: 'Meal', tags: ['breakfast', 'side'] }] }, allowHttp: [404] }, async ({ page, stub }) => {
    await page.locator('.recipe-card').first().waitFor();
    await settle(page);
    assert.equal(count(stub, 'GET', '/api/tags'), 1);
    assert.equal(count(stub, 'GET', '/api/categories'), 1);
    assert.equal(count(stub, 'GET', '/api/me'), 1);
    // the menus were drawn from them
    await page.getByRole('button', { name: 'Meal' }).waitFor();
    // a change made here loads them again (state.dataChanged), once
    await page.evaluate(async () => (await import('/assets/js/core/state.js')).dataChanged());
    await settle(page);
    assert.equal(count(stub, 'GET', '/api/tags'), 2);
    // and Home shown again later asks again (the answer may have changed elsewhere)
    await page.evaluate(() => { location.hash = '#/r/bread'; });
    await page.locator('article.recipe-page').waitFor();
    await page.waitForTimeout(2100);
    await page.evaluate(() => { location.hash = '#/'; });
    await page.locator('.recipe-card').first().waitFor();
    await settle(page);
    assert.equal(count(stub, 'GET', '/api/tags'), 3);
  }));

test('a login through the form on a recipe page asks /api/me once (the theme and the page share it)', () =>
  withPage({ hash: '#/login?next=%23%2Fr%2Fbread' }, async ({ page, stub }) => {
    await page.getByLabel('User name').waitFor();
    const before = count(stub, 'GET', '/api/me');
    // a slow /api/me, so both callers are waiting at the same time
    const me = await hold(page, (u) => u.pathname === '/api/me');
    await page.getByLabel('User name').fill('alice');
    await page.getByLabel('Password').fill('pw');
    await page.keyboard.press('Enter');
    await page.waitForFunction(() => location.hash === '#/r/bread');
    await page.waitForTimeout(300);
    me.release();
    await page.locator('article.recipe-page').waitFor();
    await settle(page);
    assert.equal(count(stub, 'GET', '/api/me') - before, 1);
    assert.equal(me.held.length, 1);
  }));

test('logout, then login as another user: an answer started for the first user is never handed to the second', () =>
  withPage({ login: 'alice', stub: { users: { alice: 'pw', bob: 'pw2' } } }, async ({ page }) => {
    await page.locator('.recipe-card').first().waitFor();
    await page.waitForLoadState('networkidle');
    const me = await hold(page, (u) => u.pathname === '/api/me');
    await page.evaluate(() => {
      window.__switch = (async () => {
        const { api } = await import('/assets/js/core/api.js');
        const state = await import('/assets/js/core/state.js');
        const gen0 = state.authGeneration();
        // a request for alice, still on its way (held)
        const first = api('/api/me');
        // alice logs out, bob logs in (what the menu and the login form do)
        await api('/api/logout', { method: 'POST', body: {} });
        state.clearSession({ logout: true });
        const bob = await api('/api/login', { method: 'POST', body: { uid: 'bob', password: 'pw2' } });
        state.setSession({ uid: bob.uid, csrf: bob.csrf, admin: !!bob.admin });
        // the same GET for bob: not joined to alice's
        const second = api('/api/me');
        await first.catch(() => null);
        return { gens: state.authGeneration() - gen0, second: (await second).uid };
      })();
    });
    await page.waitForFunction(() => true);
    for (let i = 0; i < 50 && me.held.length < 2; i++) await page.waitForTimeout(20);
    assert.equal(me.held.length, 2, 'two requests: the second was not joined to the first');
    me.release();
    const r = await page.evaluate(() => window.__switch);
    assert.equal(r.second, 'bob');
    assert.equal(r.gens, 2, 'the logout and the login each started a new generation');
  }));

test('logout, then login as another user through the menu and the form: the page shows the new user', () =>
  withPage({ login: 'alice', stub: { users: { alice: 'pw', bob: 'pw2' }, admins: ['alice'] } }, async ({ page, stub }) => {
    await page.locator('.recipe-card').first().waitFor();
    await page.getByRole('button', { name: /^Menu, logged in as alice/ }).click();
    await page.getByRole('menuitem', { name: 'Log out' }).click();
    await page.getByRole('button', { name: 'Menu', exact: true }).waitFor();
    await page.evaluate(() => { location.hash = '#/login'; });
    await page.getByLabel('User name').fill('bob');
    await page.getByLabel('Password').fill('pw2');
    await page.keyboard.press('Enter');
    await page.getByRole('button', { name: /^Menu, logged in as bob/ }).waitFor();
    await settle(page);
    const s = await page.evaluate(async () => (await import('/assets/js/core/state.js')).getSession());
    assert.equal(s.user, 'bob');
    assert.equal(s.admin, false, 'nothing of alice (an administrator) is left');
    // the version is kept per account: asked again after the switch
    await page.evaluate(() => { location.hash = '#/library'; });
    await page.getByRole('heading', { name: 'Library', level: 1 }).waitFor();
    await settle(page);
    assert.equal(count(stub, 'GET', '/api/version'), 1);
  }));

test('two callers of one GET: cancelling one leaves the request for the other; cancelling both aborts it', () =>
  withPage({}, async ({ page, stub }) => {
    await page.locator('.recipe-card').first().waitFor();
    await settle(page);
    const aborted = abortedLog(page);
    const tags = await hold(page, (u) => u.pathname === '/api/tags');
    const before = count(stub, 'GET', '/api/tags');
    // one caller gives up (a navigation away from its view), the other still waits
    await page.evaluate(() => {
      window.__shared = (async () => {
        const { api } = await import('/assets/js/core/api.js');
        const a = new AbortController(), b = new AbortController();
        const pa = api('/api/tags', { signal: a.signal }).then(() => 'answer', (e) => (e.aborted ? 'cancelled' : 'error: ' + e.message));
        const pb = api('/api/tags', { signal: b.signal }).then((d) => 'answer:' + d.items.length, (e) => (e.aborted ? 'cancelled' : 'error: ' + e.message));
        a.abort();
        return [await pa, await pb];
      })();
    });
    await page.waitForTimeout(200);
    assert.equal(tags.held.length, 1, 'one request for both');
    assert.deepEqual(aborted, [], 'not aborted while a caller waits');
    tags.release();
    const r = await page.evaluate(() => window.__shared);
    assert.equal(r[0], 'cancelled');
    assert.match(r[1], /^answer:\d+$/);
    assert.equal(count(stub, 'GET', '/api/tags') - before, 1);
    // both give up: the request itself is aborted
    await page.unrouteAll({ behavior: 'ignoreErrors' });
    const again = await hold(page, (u) => u.pathname === '/api/categories');
    const r2 = await page.evaluate(async () => {
      const { api } = await import('/assets/js/core/api.js');
      const a = new AbortController(), b = new AbortController();
      const pa = api('/api/categories', { signal: a.signal }).catch((e) => e.aborted);
      const pb = api('/api/categories', { signal: b.signal }).catch((e) => e.aborted);
      await new Promise((r) => setTimeout(r, 100));
      a.abort(); b.abort();
      return [await pa, await pb];
    });
    assert.deepEqual(r2, [true, true]);
    await page.waitForFunction(() => true);
    await page.waitForTimeout(100);
    assert.equal(again.held.length, 1);
    assert.ok(aborted.some((p) => p === '/api/categories'), 'the request was aborted: ' + aborted.join(', '));
    again.release();
    // a new caller afterwards gets a fresh request, not the aborted one
    await page.unrouteAll({ behavior: 'ignoreErrors' });
    const n = await page.evaluate(async () => (await (await import('/assets/js/core/api.js')).api('/api/categories')).items.length);
    assert.ok(n > 0);
  }));

test('GET /api/version is kept for the page\'s lifetime', () =>
  withPage({ hash: '#/library' }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Library', level: 1 }).waitFor();
    await settle(page);
    // the first visit shares the shell's sync request while it is on its way; on a slow machine
    // that one has come back already and the page asks again: 1 or 2
    const first = count(stub, 'GET', '/api/sync/status');
    assert.ok(first === 1 || first === 2, `the first visit asked ${first} times`);
    await page.evaluate(() => { location.hash = '#/'; });
    await page.locator('.recipe-card').first().waitFor();
    await page.evaluate(() => { location.hash = '#/library'; });
    await page.getByRole('heading', { name: 'Library', level: 1 }).waitFor();
    await settle(page);
    assert.equal(count(stub, 'GET', '/api/version'), 1);
    assert.equal(count(stub, 'GET', '/api/sync/status'), first + 1, 'the sync state is asked for again on the next visit');
  }));

// ---- Home search ---------------------------------------------------------------------------------

test('rapid searches: each new search cancels the one still on its way; only the last answer is shown, with no error', () =>
  withPage({ stub: { pictures: true, tagGroups: [{ name: 'Meal', tags: ['breakfast', 'side'] }] }, allowHttp: [404] }, async ({ page, stub }) => {
    await page.locator('.recipe-card').first().waitFor();
    await settle(page);
    const aborted = abortedLog(page);
    // a slow server: every list and facet answer takes 600 ms
    await page.route((u) => (u.pathname === '/api/recipes' || u.pathname === '/api/facets') && u.searchParams.has('q'), async (route) => {
      await new Promise((r) => setTimeout(r, 600));
      try { await route.continue(); } catch { /* aborted */ }
    });
    await page.click('#q');
    // a pause longer than the search field's debounce (250 ms) after each key: every key searches
    for (const ch of 'tomat') { await page.keyboard.type(ch); await page.waitForTimeout(320); }
    await page.waitForFunction(() => /for “tomat”$/.test(document.querySelector('main .result-count')?.textContent || ''), null, { timeout: 5000 });
    await settle(page);
    const lists = aborted.filter((p) => p.startsWith('/api/recipes?'));
    const facets = aborted.filter((p) => p.startsWith('/api/facets?'));
    assert.ok(lists.length >= 3, 'earlier list requests were cancelled: ' + aborted.join(', '));
    assert.ok(facets.length >= 3, 'earlier facet requests were cancelled: ' + aborted.join(', '));
    assert.ok(!lists.some((p) => /q=tomat(&|$)/.test(p)), 'the last search was not cancelled');
    // a cancelled request is no failure: no banner, no toast (and the harness saw no console error)
    assert.equal(await page.locator('main .banner, .toast').count(), 0);
    assert.ok((await page.locator('.recipe-card h2').allTextContents()).includes('Tomato Soup'));
  }));

test('leaving Home while its list loads cancels the request, without an error', () =>
  withPage({}, async ({ page }) => {
    await page.locator('.recipe-card').first().waitFor();
    const aborted = abortedLog(page);
    const list = await hold(page, (u) => u.pathname === '/api/recipes' && u.searchParams.get('q') === 'bread');
    await page.evaluate(() => { location.hash = '#/?q=bread'; });
    await page.waitForFunction(() => document.querySelector('.home-results.is-updating'));
    await page.evaluate(() => { location.hash = '#/r/bread'; });
    await page.locator('article.recipe-page').waitFor();
    await page.waitForTimeout(150);
    list.release();
    assert.ok(aborted.some((p) => p.startsWith('/api/recipes?q=bread')), aborted.join(', '));
    assert.equal(await page.locator('main .banner').count(), 0);
  }));

// ---- the editor's preview ----------------------------------------------------------------------

test('editor preview: a new preview cancels the one on its way; leaving the editor cancels it too', () =>
  withPage({ login: 'alice', hash: '#/r/bread/edit' }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Edit recipe' }).waitFor();
    await page.locator('.preview-box p.muted').filter({ hasText: /^Preview/ }).waitFor();
    const aborted = abortedLog(page);
    const pv = await hold(page, (u) => u.pathname === '/api/recipes/preview');
    await page.fill('input[name=source]', 'Bakery');
    await page.waitForFunction(() => true);
    await page.waitForTimeout(450);
    await page.fill('input[name=source]', 'Bakery two');
    await page.waitForTimeout(450);
    assert.equal(pv.held.length, 2, JSON.stringify(pv.bodies));
    assert.equal(aborted.filter((p) => p === '/api/recipes/preview').length, 1, 'the first preview was cancelled by the second');
    // leave (the change is thrown away): the preview still on its way is cancelled
    await page.getByRole('link', { name: 'Cancel' }).click();
    await page.getByRole('dialog', { name: 'Leave without saving?' }).getByRole('button', { name: 'Leave' }).click();
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    await page.waitForTimeout(100);
    // (leaving the field may have asked for one more preview while the dialog was open)
    assert.ok(pv.held.length >= 2);
    assert.equal(aborted.filter((p) => p === '/api/recipes/preview').length, pv.held.length, 'every preview on its way was cancelled');
    pv.release();
    assert.equal(await page.locator('main .banner-error').count(), 0);
  }));

test('editor preview on a phone: none while typing in the Form pane; one when Preview is shown, and save checks first', () =>
  withPage({ login: 'alice', hash: '#/r/bread/edit', viewport: PHONE }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Edit recipe' }).waitFor();
    // the page's first preview (problems in the text as loaded) is still asked for
    await waitForRequests(stub, 'POST', '/api/recipes/preview', 1);
    await settle(page);
    const previews = () => count(stub, 'POST', '/api/recipes/preview');
    await page.fill('input[name=source]', 'Bakery');
    await page.locator('textarea[name=body]').press('End');
    await page.keyboard.type(' More.');
    await page.waitForTimeout(700);
    assert.equal(previews(), 1, 'no preview while it is not on screen');
    await page.getByRole('radio', { name: 'Preview' }).click();
    await waitForRequests(stub, 'POST', '/api/recipes/preview', 2);
    await page.waitForFunction(() => /More\./.test(document.querySelector('.preview-recipe').textContent));
    // back in the Form pane typing sends none again; Save checks with one
    await page.getByRole('radio', { name: 'Form' }).click();
    await page.fill('input[name=source]', 'Bakery 2');
    await page.waitForTimeout(700);
    assert.equal(previews(), 2);
    await page.locator('form button[type=submit]').click();
    await page.locator('article.recipe-page').waitFor();
    assert.equal(previews(), 3, 'save asked for a preview first');
  }));

test('editor preview on a wide screen: previewed while typing, as before', () =>
  withPage({ login: 'alice', hash: '#/r/bread/edit' }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Edit recipe' }).waitFor();
    await waitForRequests(stub, 'POST', '/api/recipes/preview', 1);
    await page.fill('input[name=source]', 'Bakery');
    await waitForRequests(stub, 'POST', '/api/recipes/preview', 2);
  }));

test('editor: "Unsaved changes" shows at once; an edit undone clears it again', () =>
  withPage({ login: 'alice', hash: '#/r/bread/edit' }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Edit recipe' }).waitFor();
    const bar = page.locator('.editor-bar-status');
    const was = await page.inputValue('input[name=source]');
    await page.fill('input[name=source]', was + 'x');
    assert.match(await bar.textContent(), /Unsaved changes/);
    await page.fill('input[name=source]', was);
    // the comparison with the saved form follows within a moment
    await page.waitForFunction(() => document.querySelector('.editor-bar-status').textContent === '');
    // and the guard compares exactly: nothing to ask
    assert.equal(await page.evaluate(async () => (await import('/assets/js/views/editor.js')).leave({ unload: true })), true);
    await page.fill('input[name=source]', was + 'y');
    assert.equal(await page.evaluate(async () => (await import('/assets/js/views/editor.js')).leave({ unload: true })), false);
  }));

test('editor: the insert popover gets one input listener however often it is opened', () =>
  withPage({ login: 'alice', hash: '#/new/type' }, async ({ page }) => {
    await page.getByRole('heading', { name: 'New recipe' }).waitFor();
    for (let i = 0; i < 3; i++) {
      await page.locator('.insert-btn[data-kind="ingredient"]').click();
      await page.locator('.insert-pop input').first().waitFor();
      await page.keyboard.press('Escape');
    }
    await page.locator('.insert-btn[data-kind="ingredient"]').click();
    await page.locator('.insert-pop input[name="ins-name"]').fill('flour');
    await page.locator('.insert-pop input[name="ins-qty"]').fill('2');
    // the popover element stays; it must not collect one input listener per opening
    const cdp = await page.context().newCDPSession(page);
    const { result } = await cdp.send('Runtime.evaluate', { expression: 'document.querySelector(".insert-pop")' });
    const { listeners } = await cdp.send('DOMDebugger.getEventListeners', { objectId: result.objectId });
    assert.equal(listeners.filter((l) => l.type === 'input').length, 1);
    assert.equal(listeners.filter((l) => l.type === 'change').length, 1);
    assert.equal(await page.locator('.insert-pop-preview').textContent(), 'Writes @flour{2}');
  }));

test('editor preview: the main picture is not made again while the text changes', () =>
  withPage({ login: 'alice', hash: '#/r/' + PASTA + '/edit', stub: { pictures: true } }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Edit recipe' }).waitFor();
    await page.locator('.preview-head img').waitFor();
    await page.evaluate(() => { window.__heroImg = document.querySelector('.preview-head img'); });
    await page.fill('input[name=description]', 'Changed');
    await page.waitForFunction(() => document.querySelector('.preview-lead')?.textContent === 'Changed');
    await page.fill('input[name=title]', 'Pasta again');
    await page.waitForFunction(() => document.querySelector('.preview-recipe-title')?.textContent === 'Pasta again');
    assert.equal(await page.evaluate(() => document.querySelector('.preview-head img') === window.__heroImg), true);
    assert.equal(await page.locator('.preview-head img').getAttribute('alt'), 'Pasta again');
  }));

// ---- HTTP cache ------------------------------------------------------------------------------------

test('Home, recipe, cook, edit and back: repeat requests are revalidated with the ETag and answered 304', () =>
  withPage({ login: 'alice', stub: { pictures: true }, allowHttp: [404] }, async ({ page, stub }) => {
    await page.locator('.recipe-card').first().waitFor();
    const go = async (hash, sel) => { await page.evaluate((h) => { location.hash = h; }, hash); await page.locator(sel).first().waitFor(); await settle(page); };
    await go('#/r/soup-1', 'article.recipe-page');
    await go('#/r/soup-1/cook', '.cook-step');
    await go('#/r/soup-1/edit', '.editor-form');
    await page.evaluate(() => history.back());
    await page.locator('.cook-step').first().waitFor();
    await settle(page);
    await go('#/', '.recipe-card');
    const detail = stub.log.filter((r) => r.method === 'GET' && r.path === '/api/recipes/soup-1');
    assert.equal(detail.length, 4, 'every screen asks the server (the edit screen always starts from a checked copy)');
    assert.equal(detail[0].status, 200);
    assert.ok(detail.slice(1).every((r) => r.status === 304 && /^W\//.test(r.headers['if-none-match'] || '')), JSON.stringify(detail.map((r) => [r.status, r.headers['if-none-match']])));
    const list = stub.log.filter((r) => r.method === 'GET' && r.path === '/api/recipes');
    assert.equal(list.at(-1).status, 304, JSON.stringify(list.map((r) => r.status)));
    // a change answers 200 with the new body again
    const d = stub.recipes.get('soup-1');
    d.title = 'Tomato Soup, roasted';
    await go('#/r/soup-1', 'article.recipe-page');
    assert.equal(stub.log.filter((r) => r.path === '/api/recipes/soup-1').at(-1).status, 200);
    assert.equal(await page.locator('h1').textContent(), 'Tomato Soup, roasted');
  }));

// ---- pictures ----------------------------------------------------------------------------------

test('pictures: the recipe\'s main picture loads first, with a srcset; cook mode loads the step on screen at once', () =>
  withPage({ stub: { pictures: true }, hash: '#/r/' + PASTA }, async ({ page }) => {
    const img = page.locator('.recipe-hero-btn img');
    await img.waitFor();
    assert.equal(await img.getAttribute('fetchpriority'), 'high');
    assert.equal(await img.getAttribute('loading'), null);
    assert.equal(await img.getAttribute('src'), '/' + PIC.MANIFEST.pasta.path);
    assert.equal(await img.getAttribute('srcset'), `/${PIC.MANIFEST.pasta.thumb} 480w, /${PIC.MANIFEST.pasta.path} 1200w`);
    assert.equal(await img.getAttribute('sizes'), '(min-width: 900px) 340px, (min-width: 700px) 280px, 100vw');
    // at 1280px and a 1x screen the picture is 340px wide: the thumbnail is enough
    await page.waitForFunction(() => document.querySelector('.recipe-hero-btn img').complete);
    assert.match(await img.evaluate((i) => i.currentSrc), /\.thumb\.jpg$/);
    // the strip's pictures are not urgent
    assert.equal(await page.locator('.recipe-strip img').first().getAttribute('loading'), 'lazy');
    await page.evaluate((id) => { location.hash = '#/r/' + id + '/cook'; }, PASTA);
    await page.locator('.cook-step').waitFor();
    for (let i = 0; i < 6 && !(await page.locator('.cook-step .cook-pic img').count()); i++) await page.getByRole('button', { name: /Next/ }).click();
    const step = page.locator('.cook-step .cook-pic img').first();
    await step.waitFor();
    assert.equal(await step.getAttribute('loading'), null);
  }));

test('pictures: the local preview of an upload is let go once the uploaded picture is shown', () =>
  withPage({ login: 'alice', hash: '#/new/type' }, async ({ page, stub }) => {
    await page.evaluate(() => {
      window.__made = []; window.__revoked = [];
      const c = URL.createObjectURL.bind(URL), r = URL.revokeObjectURL.bind(URL);
      URL.createObjectURL = (b) => { const u = c(b); window.__made.push(u); return u; };
      URL.revokeObjectURL = (u) => { window.__revoked.push(u); return r(u); };
    });
    const section = page.getByRole('region', { name: 'Pictures' });
    await section.waitFor();
    const b64 = await page.evaluate(() => { const c = document.createElement('canvas'); c.width = 900; c.height = 600; const g = c.getContext('2d'); g.fillStyle = '#c84'; g.fillRect(0, 0, 900, 600); return c.toDataURL('image/jpeg', 0.9).split(',')[1]; });
    const release = stub.holdImageUploads();
    const [fc] = await Promise.all([page.waitForEvent('filechooser'), section.getByRole('button', { name: 'Add main picture' }).click()]);
    await fc.setFiles({ name: 'a.jpg', mimeType: 'image/jpeg', buffer: Buffer.from(b64, 'base64') });
    // while uploading, the local preview shows
    await page.waitForFunction(() => [...document.querySelectorAll('.pics-main img')].some((i) => i.src.startsWith('blob:')));
    const preview = await page.evaluate(() => [...document.querySelectorAll('.pics-main img')].find((i) => i.src.startsWith('blob:')).src);
    release();
    await section.getByRole('button', { name: 'Replace the main picture' }).waitFor();
    const r = await page.evaluate(() => ({ made: window.__made, revoked: window.__revoked }));
    assert.ok(r.revoked.includes(preview), 'the preview was revoked: ' + JSON.stringify(r));
  }));

// ---- the recipe page's layout ------------------------------------------------------------------

test('recipe page: its ResizeObserver and media query listener are let go on leaving and when the page is drawn again', () =>
  withPage({ login: 'alice', stub: { pictures: true }, allowHttp: [404] }, async ({ page }) => {
    // the counting starts after Home has drawn its first list (and made that list's observer):
    // on a slow machine it could otherwise start first and count that observer too
    await page.locator('.recipe-card').first().waitFor();
    await page.waitForTimeout(200);
    await page.evaluate(() => {
      // count the observers that observe something and the change listeners of media queries
      const RO = window.ResizeObserver;
      window.__ro = new Set();
      window.ResizeObserver = class extends RO {
        observe(...a) { window.__ro.add(this); return super.observe(...a); }
        disconnect() { window.__ro.delete(this); return super.disconnect(); }
      };
      window.__mql = 0;
      const mm = window.matchMedia.bind(window);
      window.matchMedia = (q) => {
        const m = mm(q);
        const add = m.addEventListener.bind(m), rm = m.removeEventListener.bind(m);
        m.addEventListener = (t, f, o) => { if (t === 'change') window.__mql++; return add(t, f, o); };
        m.removeEventListener = (t, f, o) => { if (t === 'change') window.__mql--; return rm(t, f, o); };
        return m;
      };
    });
    await page.locator('.recipe-card').first().waitFor();
    const counts = () => page.evaluate(() => [window.__ro.size, window.__mql]);
    // the counts a page reaches once it has settled (polled: a slow machine needs longer than 100 ms)
    const settled = async (want) => {
      let c = await counts();
      for (let i = 0; i < 50 && (c[0] !== want[0] || c[1] !== want[1]); i++) { await page.waitForTimeout(100); c = await counts(); }
      return c;
    };
    const base = await counts();
    await page.evaluate((id) => { location.hash = '#/r/' + id; }, PASTA);
    await page.locator('.recipe-hero').waitFor();
    const on = await settled([base[0] + 1, base[1] + 1]);
    assert.deepEqual(on, [base[0] + 1, base[1] + 1], 'one observer and one listener for the page');
    // drawn again in place (the session changed): still one of each
    for (let i = 0; i < 3; i++) {
      await page.evaluate(async () => { const s = await import('/assets/js/core/state.js'); s.setSession({ uid: s.user(), csrf: s.csrf(), can: { ...s.getSession().can, note: !s.can('note') } }, { fromMe: true }); });
      await page.waitForTimeout(50);
    }
    assert.deepEqual(await counts(), on);
    await page.evaluate(() => { location.hash = '#/'; });
    await page.locator('.recipe-card').first().waitFor();
    // Home watches its list of cards (views/home.js watchLabels): one observer, new with this list,
    // and the window's width for its filter row (watchPhone): one listener, new with this page.
    // Those of the first visit were there before the counting began, let go on leaving Home.
    assert.deepEqual(await settled([base[0] + 1, base[1] + 1]), [base[0] + 1, base[1] + 1], 'all let go on leaving');
    await page.evaluate((id) => { location.hash = '#/r/' + id; }, PASTA);
    await page.locator('.recipe-hero').waitFor();
    assert.deepEqual(await settled(on), on, 'Home lets its observer go too');
  }));

test('recipe page: More opens and closes the folded description; the layout follows a resize', () =>
  withPage({ stub: { pictures: true }, hash: '#/r/' + PASTA }, async ({ page, stub }) => {
    await page.locator('.recipe-hero').waitFor();
    // a long description
    stub.recipes.get(PASTA).description = 'A slow ragù of tomatoes, garlic and good olive oil, simmered until deep red. '.repeat(10);
    await page.evaluate(async () => (await import('/assets/js/core/router.js')).reload());
    const more = page.locator('.recipe-lead-more');
    await more.waitFor();
    const lead = page.locator('.recipe-head .lead');
    const folded = await lead.evaluate((l) => l.getBoundingClientRect().height);
    const pic = await page.locator('.recipe-hero-btn').evaluate((p) => p.getBoundingClientRect().bottom);
    assert.ok(await lead.evaluate((l, b) => l.getBoundingClientRect().bottom <= b + 1, pic), 'folded level with the picture');
    await more.click();
    assert.equal(await more.textContent(), 'Less');
    assert.ok(await lead.evaluate((l) => l.getBoundingClientRect().height) > folded + 20);
    await more.click();
    assert.equal(await more.textContent(), 'More');
    // narrower: the body's pull follows (from 900px only)
    const pulled = () => page.locator('.recipe-layout').evaluate((l) => ['--pull-aside', '--pull-main'].map((k) => l.style.getPropertyValue(k)));
    assert.notDeepEqual(await pulled(), ['0px', '0px']);
    await page.setViewportSize({ width: 800, height: 800 });
    await page.waitForFunction(() => ['--pull-aside', '--pull-main'].every((k) => document.querySelector('.recipe-layout').style.getPropertyValue(k) === '0px'));
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.waitForFunction(() => ['--pull-aside', '--pull-main'].some((k) => document.querySelector('.recipe-layout').style.getPropertyValue(k) !== '0px'));
  }));

// ---- Home list rows ----------------------------------------------------------------------------

/** 100 recipes, so the list is longer than the window. */
function manyRecipes(stub) {
  const base = stub.recipes.get('0e2a9b71-8c6d-5cd5-9b75-116c4a2a1fe8');
  for (let i = 1; i <= 100; i++) {
    const id = 'many-' + i;
    stub.recipes.set(id, { ...JSON.parse(JSON.stringify(base)), id, slug: id, path: id + '.cook', title: `Bread no. ${String(i).padStart(3, '0')}` });
  }
}

test('Home in the List layout: rows off screen are skipped (content-visibility) without moving the scroll bar or the keyboard', () =>
  withPage({ viewport: { width: 1280, height: 700 } }, async ({ page, stub }) => {
    manyRecipes(stub);
    await page.evaluate(() => localStorage.setItem('simmer-home-view', 'list'));
    await page.reload();
    await page.waitForFunction(() => document.querySelectorAll('.recipe-card').length >= 100);
    await page.waitForTimeout(200);
    assert.equal(await page.locator('.recipe-card').first().evaluate((c) => getComputedStyle(c).contentVisibility), 'auto');
    // scrolling down draws the rows; a row keeps the height it had once drawn (`auto`), so a second
    // pass changes nothing, and what is on screen never moves while rows below it are drawn
    const pass = async () => {
      const h = await page.evaluate(() => document.documentElement.scrollHeight);
      for (let y = 0; y < h; y += 500) {
        await page.evaluate((y) => window.scrollTo(0, y), y);
        await page.waitForTimeout(16);
        const top = await page.evaluate(() => { const c = document.elementFromPoint(640, 200)?.closest('.recipe-card'); return c ? [c.dataset.id, c.getBoundingClientRect().top] : null; });
        await page.waitForTimeout(32);
        if (top) assert.equal(await page.evaluate((id) => document.querySelector(`.recipe-card[data-id="${id}"]`).getBoundingClientRect().top, top[0]), top[1], 'the row on screen did not move');
      }
      return page.evaluate(() => document.documentElement.scrollHeight);
    };
    const h1 = await pass();
    await page.evaluate(() => window.scrollTo(0, 0));
    const h2 = await pass();
    assert.equal(h2, h1, 'the page keeps its height once every row was drawn');
    // the keyboard reaches a row far down, which is drawn and scrolled into view
    await page.evaluate(() => window.scrollTo(0, 0));
    const far = page.locator('.recipe-card').nth(80);
    await far.focus();
    const box = await far.evaluate((c) => { const r = c.getBoundingClientRect(); return [r.top, r.bottom, innerHeight, c.querySelector('h2').getBoundingClientRect().height]; });
    assert.ok(box[0] >= 0 && box[1] <= box[2], 'the focused row is on screen: ' + box);
    assert.ok(box[3] > 0, 'and drawn');
    // the Cards layout keeps its subgrid: no containment there
    await page.getByRole('button', { name: 'Cards' }).click();
    assert.equal(await page.locator('.recipe-card').first().evaluate((c) => getComputedStyle(c).contentVisibility), 'visible');
  }));
