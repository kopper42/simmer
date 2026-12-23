'use strict';
// Data containing HTML or script must render as inert text everywhere it is shown; the page
// runs under a strict CSP (the stub sends the policy the server sends, PAGE_CSP in
// src/security_headers.rs) with no inline code.
const { test, after } = require('node:test');
const fs = require('node:fs');
const path = require('node:path');
const { withPage, closeBrowser, assert } = require('./lib/harness.cjs');
const { DUMP, CSP } = require('./lib/stub-server.cjs');
after(closeBrowser);

const ROOT = path.resolve(__dirname, '../..');
const X = (n) => `<img src=x onerror="window.__xss=${n}"><script>window.__xss=${n}</script>`;
const EVIL_ID = '11111111-2222-4333-8444-555555555555';

function evilRecipe() {
  const d = JSON.parse(JSON.stringify(DUMP.detail_pasta));
  Object.assign(d, {
    id: EVIL_ID, slug: 'evil', path: 'evil<b>.cook', title: 'Evil ' + X(1), description: 'Desc ' + X(2),
    servings_text: X(3), source: X(4), tags: ['t' + X(5)], categories: ['c' + X(6)],
    stale: true,
    diagnostic: { path: 'evil<b>.cook', blob_sha: 'abc', commit_sha: null, message: 'bad ' + X(7), recorded_at: '2026-12-05T00:00:00Z', has_stale_row: true },
    cook_source: '---\ntitle: ' + X(8) + '\n---\n\nStep ' + X(9) + '\n',
  });
  d.sections[0].name = 'Section ' + X(10);
  const step = d.sections[0].items[0].segments;
  step[0].text = 'Heat ' + X(11);
  step[1].name = 'oil ' + X(12);
  step[3].name = 'pan ' + X(13);
  d.sections[0].items[1].text = 'Note ' + X(14);
  d.sections[1].items[0].segments.find((s) => s.type === 'timer').name = 'boil ' + X(15);
  d.ingredients[0].name = 'oil ' + X(12);
  d.ingredients[0].note = 'note ' + X(16);
  d.cookware[0].name = 'pan ' + X(13);
  return d;
}

async function assertInert(page, label) {
  const r = await page.evaluate(() => ({
    xss: window.__xss,
    // the app's own icons are inline SVG built from fixed path data (core/icons.js): they carry
    // data-icon; generated print QR codes are also allowed. The page's own scripts are the theme boot script
    // and main.js
    injected: document.querySelectorAll(':is(header, main, footer, dialog, #timer-dock, #toasts, #global-banners) :is(img, script, svg:not(.icon[data-icon]):not(.print-link .print-qr), iframe, object, embed)').length + document.querySelectorAll('script:not([src="/assets/js/theme-boot.js"]):not([src="/assets/js/main.js"])').length,
    handlers: [...document.querySelectorAll('*')].filter((e) => [...e.attributes].some((a) => a.name.startsWith('on'))).map((e) => e.outerHTML.slice(0, 80)),
    jsLinks: [...document.querySelectorAll('[href]')].map((a) => a.getAttribute('href')).filter((h) => /^\s*(javascript|data|vbscript):/i.test(h)),
    // a computed custom property set with style.setProperty('--x', v) is allowed (UI_HANDBOOK.md); nothing else
    styles: [...document.querySelectorAll('[style]:not(html)')].filter((e) => [...e.style].some((p) => !p.startsWith('--'))).length + document.querySelectorAll('style').length,
  }));
  assert.equal(r.xss, undefined, label + ': script ran');
  assert.equal(r.injected, 0, label + ': markup was injected');
  assert.deepEqual(r.handlers, [], label + ': inline handlers present');
  assert.deepEqual(r.jsLinks, [], label + ': script URLs present');
  assert.equal(r.styles, 0, label + ': inline style attributes or elements present');
}

test('recipe view, shell, footer and timer dock render hostile data as text', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    stub.addRecipe(evilRecipe());
    stub.syncStatus.diagnostics = [{ path: 'x<img src=x onerror="window.__xss=20">.cook', blob_sha: 'abc<b>', commit_sha: null, message: X(21), recorded_at: '2026-12-05T00:00:00Z', has_stale_row: false }];
    await page.reload();
    await page.waitForFunction(() => document.documentElement.dataset.ready === 'true');
    await page.locator('footer a.diag-link').waitFor();
    await assertInert(page, 'shell');

    await page.evaluate((id) => { location.hash = '#/r/' + id; }, EVIL_ID);
    await page.waitForFunction(() => document.documentElement.dataset.route === 'recipe' && document.querySelector('main h1.title-xl'));
    assert.equal(await page.locator('main h1').textContent(), 'Evil ' + X(1));
    assert.equal(await page.title(), 'Evil ' + X(1) + ' · Simmer');
    assert.match(await page.locator('.banner').first().textContent(), /bad <img src=x onerror/);
    assert.match(await page.locator('ol.steps').first().textContent(), /Heat <img src=x/);
    assert.match(await page.locator('.note').textContent(), /Note <img/);
    assert.match(await page.locator('main .chip-timer').nth(1).textContent(), /boil <img/);
    assert.ok((await page.locator('main .tag').allTextContents()).some((t) => t.startsWith('t<img')));
    await assertInert(page, 'recipe view');
    // a timer started from a hostile step shows its label in the dock as text
    await page.locator('main .chip-timer').nth(1).click();
    await page.locator('#timer-dock .timer-item').waitFor();
    assert.match(await page.locator('#timer-dock').textContent(), /Evil <img/);
    await assertInert(page, 'timer dock');
  }));

test('API error messages render as text in banners and toasts', () =>
  withPage({ login: 'alice', hash: '#/r/bread', allowHttp: [400] }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    stub.override('POST', /\/scale$/, 400, { error: { code: 'bad_request', message: X(33) } });
    await page.evaluate(async () => {
      const { api } = await import('/assets/js/core/api.js');
      const ui = await import('/assets/js/core/ui.js');
      try { await api('/api/recipes/bread/scale', { method: 'POST', body: { mode: 'linear', occurrence: 0, quantity: '1' } }); } catch (e) {
        document.querySelector('main').prepend(ui.errorBanner(e));
        ui.toast(e.message, { kind: 'error' });
      }
    });
    await page.locator('main .banner').first().waitFor();
    assert.match(await page.locator('main .banner').first().textContent(), /<script>window.__xss=33<\/script>/);
    assert.match(await page.locator('#toasts').textContent(), /<script>window.__xss=33<\/script>/);
    await assertInert(page, 'error banner');
  }));

test('the Markdown renderer escapes everything and allows only its own small tag set', () =>
  withPage({}, async ({ page }) => {
    const r = await page.evaluate(async (x) => {
      const { setMarkdown, renderMd } = await import('/assets/js/core/markdown.js');
      const box = document.createElement('div');
      box.className = 'prose';
      document.querySelector('main').append(box);
      setMarkdown(box, '**' + x + '** and `<script>window.__xss=31</script>` [x](javascript:window.__xss=32)\n\n- one\n- two');
      const tags = [...new Set([...box.querySelectorAll('*')].map((e) => e.tagName.toLowerCase()))].sort();
      return { text: box.textContent, strong: box.querySelectorAll('strong').length, code: box.querySelectorAll('code').length, tags, a: box.querySelectorAll('a').length, raw: renderMd('<b>x</b>') };
    }, X(30));
    assert.match(r.text, /<img src=x onerror="window.__xss=30">/);
    assert.equal(r.strong, 1);
    assert.equal(r.code, 1);
    assert.match(r.text, /• one/);
    assert.deepEqual(r.tags, ['br', 'code', 'strong'], 'only the fixed attribute-free tags');
    assert.equal(r.a, 0, 'no links at all');
    assert.equal(r.raw.includes('<b>'), false);
    await assertInert(page, 'markdown');
  }));

test('static check: the only HTML sink is setMarkdown (escaped renderMd); no inline code or styles in JS', () => {
  const files = [];
  const walk = (d) => { for (const e of fs.readdirSync(d, { withFileTypes: true })) { const p = path.join(d, e.name); if (e.isDirectory()) walk(p); else if (p.endsWith('.js')) files.push(p); } };
  walk(path.join(ROOT, 'static/assets/js'));
  assert.ok(files.length >= 20, 'all modules found');
  const sinks = [];
  for (const f of files) {
    const src = fs.readFileSync(f, 'utf8');
    for (const m of src.matchAll(/\.(innerHTML|outerHTML)\s*=|insertAdjacentHTML|document\.write|\beval\(|new Function\(|setTimeout\(\s*['"`]|setInterval\(\s*['"`]|\.setAttribute\(\s*['"]on|\.setAttribute\(\s*['"]style['"]|\.style\.cssText|\bcreateContextualFragment\b|\bDOMParser\b/g)) {
      sinks.push(path.relative(ROOT, f) + ': ' + m[0]);
    }
  }
  assert.deepEqual(sinks, ['static/assets/js/core/markdown.js: .innerHTML ='], 'only one HTML sink is allowed');
  const md = fs.readFileSync(path.join(ROOT, 'static/assets/js/core/markdown.js'), 'utf8');
  assert.match(md, /node\.innerHTML = renderMd\(/, 'the one sink is the escaped Markdown renderer');
});

test('static check: index.html is a shell with no inline script, style or handler; every asset comes from /assets/', () => {
  const html = fs.readFileSync(path.join(ROOT, 'static/index.html'), 'utf8');
  assert.doesNotMatch(html, /\son[a-z]+\s*=/i, 'no inline event handler attributes');
  assert.doesNotMatch(html, /\sstyle\s*=/i, 'no style attributes');
  assert.doesNotMatch(html, /<style/i, 'no style elements');
  const scripts = [...html.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script>/gi)];
  // two script elements, both without inline code: the classic theme boot script (in <head>
  // before the stylesheets, docs/UI_HANDBOOK.md) and the app's module
  assert.equal(scripts.length, 2, 'two script elements');
  for (const sc of scripts) assert.equal(sc[2].trim(), '', 'no inline code');
  assert.equal(scripts[0][1].trim(), 'src="/assets/js/theme-boot.js"');
  assert.match(scripts[1][1], /type="module"/);
  assert.match(scripts[1][1], /src="\/assets\/js\/main\.js"/);
  assert.doesNotMatch(html, /javascript:/i);
  const refs = [...html.matchAll(/\s(?:src|href)="([^"]+)"/g)].map((m) => m[1]).filter((u) => !u.startsWith('#'));
  assert.ok(refs.length >= 5);
  for (const u of refs) {
    assert.match(u, /^\/assets\/[a-z0-9/._-]+$/, `${u} is served from /assets/`);
    assert.ok(fs.existsSync(path.join(ROOT, 'static', u)), `${u} exists`);
  }
});

test('the page runs under a strict CSP without a single violation', () =>
  withPage({ login: 'alice' }, async ({ page }) => {
    const res = await page.goto('/');
    assert.equal(res.headers()['content-security-policy'], CSP);
    assert.match(CSP, /script-src 'self'(;|$)/);
    assert.match(CSP, /style-src 'self'(;|$)/);
    await page.waitForFunction(() => document.documentElement.dataset.ready === 'true');
    await page.evaluate(() => { window.__csp = []; document.addEventListener('securitypolicyviolation', (e) => window.__csp.push(e.violatedDirective + ' ' + e.blockedURI)); });
    for (const hash of ['#/', '#/r/garlic-pasta', '#/library', '#/settings', '#/import', '#/new', '#/r/bread/edit', '#/r/bread/cook', '#/styleguide', '#/login']) {
      await page.evaluate((h) => { location.hash = h; }, hash);
      await page.waitForFunction((h) => document.documentElement.dataset.route && location.hash === h, hash);
      await page.locator('main h1').first().waitFor();
    }
    await page.evaluate(() => { location.hash = '#/r/garlic-pasta'; });
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    await page.locator('main .chip-timer').first().click();
    await page.locator('#timer-dock .timer-item').waitFor();
    assert.deepEqual(await page.evaluate(() => window.__csp), []);
  }));

// ---- the screens: recipe and server text is rendered as text everywhere ------------------------

test('ask: model answers render through the safe Markdown renderer', () =>
  withPage({ login: 'alice', hash: '#/r/bread' }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    stub.askAnswer = '**' + X(30) + '** and `<script>window.__xss=31</script>` [x](javascript:window.__xss=32)';
    await page.getByRole('button', { name: 'Ask', exact: true }).click();
    const d = page.getByRole('dialog', { name: 'Ask about this recipe' });
    await d.getByLabel('Your question').fill('q ' + X(35));
    await d.getByRole('button', { name: 'Ask', exact: true }).click();
    const b = d.locator('.bubble.assistant:not(.is-pending)');
    await b.waitFor();
    assert.match(await b.textContent(), /<img src=x onerror="window.__xss=30">/);
    assert.equal(await b.locator('strong').count(), 1);
    assert.equal(await d.locator('.bubble.user').textContent(), 'q ' + X(35), 'the question is text');
    await assertInert(page, 'ask');
  }));

