#!/usr/bin/env node
'use strict';
// Screenshots of the UI against the stub API, at several widths, light and dark.
//
// Usage (via the wrapper, which finds Playwright like tests/ui/run.sh does):
//   tests/ui/tools/screenshot.sh --route '#/styleguide' [--out DIR] [--widths 360,768,1280]
//       [--themes light,dark] [--login alice] [--admin] [--name styleguide] [--viewport-only]
//       [--wait 'css selector'] [--click 'css selector'] [--height 900] [--delay 300] [--split 1600]
//       [--palette sage]
//
// Writes DIR/<name>-<width>-<theme>.png (full page unless --viewport-only) and prints each path.
// --login logs in through the API before loading the page (stub users: alice/pw); --admin makes
// that user an administrator. --click clicks an element after loading (e.g. to open a menu).
// --split N also writes the full page in N-pixel slices (<name>-<width>-<theme>-<i>.png), handy
// for reading long pages. --palette sets <html data-palette> (static/assets/css/themes.css) and
// adds the palette to the file names (<name>-<palette>-<width>-<theme>.png).
// Fails if the page logs a console error or a page error (same rule as the test harness).

const path = require('node:path');
const fs = require('node:fs');
const { chromium } = require('playwright');
const { Stub } = require('../lib/stub-server.cjs');

function args() {
  const a = { route: '#/', out: path.resolve(process.cwd(), 'screenshots'), widths: '360,768,1280', themes: 'light,dark', login: null, admin: false, name: null, viewportOnly: false, wait: null, click: null, height: 900, delay: 300, split: 0, palette: null };
  const v = process.argv.slice(2);
  for (let i = 0; i < v.length; i++) {
    const k = v[i];
    const next = () => v[++i];
    if (k === '--route') a.route = next();
    else if (k === '--out') a.out = path.resolve(next());
    else if (k === '--widths') a.widths = next();
    else if (k === '--themes') a.themes = next();
    else if (k === '--login') a.login = next();
    else if (k === '--admin') a.admin = true;
    else if (k === '--name') a.name = next();
    else if (k === '--viewport-only') a.viewportOnly = true;
    else if (k === '--wait') a.wait = next();
    else if (k === '--click') a.click = next();
    else if (k === '--height') a.height = Number(next());
    else if (k === '--delay') a.delay = Number(next());
    else if (k === '--split') a.split = Number(next());
    else if (k === '--palette') a.palette = next();
    else if (k === '-h' || k === '--help') { console.log(fs.readFileSync(__filename, 'utf8').split('\n').slice(2, 18).join('\n')); process.exit(0); }
    else throw new Error('unknown argument ' + k);
  }
  if (!a.name) a.name = (a.route.replace(/^#\/?/, '').replace(/[^a-z0-9]+/gi, '-').replace(/^-|-$/g, '') || 'home');
  if (a.palette) a.name += '-' + a.palette;
  return a;
}

(async () => {
  const a = args();
  fs.mkdirSync(a.out, { recursive: true });
  const browser = await chromium.launch({ headless: true });
  let failed = false;
  try {
    for (const theme of a.themes.split(',')) {
      for (const width of a.widths.split(',').map(Number)) {
        const stub = await new Stub(a.admin && a.login ? { admins: [a.login] } : {}).start();
        const context = await browser.newContext({ baseURL: stub.url, viewport: { width, height: a.height }, colorScheme: theme, deviceScaleFactor: 1 });
        const page = await context.newPage();
        const problems = [];
        page.on('pageerror', (e) => problems.push('pageerror: ' + e.message));
        page.on('console', (m) => { if (m.type() === 'error') problems.push('console.error: ' + m.text()); });
        try {
          if (a.login) {
            const r = await context.request.post('/api/login', { data: { uid: a.login, password: stub.opts.users[a.login] } });
            if (r.status() !== 200) throw new Error('login failed: ' + r.status());
          }
          if (a.palette) await page.addInitScript((id) => { document.addEventListener('readystatechange', () => document.documentElement.setAttribute('data-palette', id), { once: true }); }, a.palette);
          await page.goto('/' + a.route);
          await page.waitForFunction(() => document.documentElement.dataset.ready === 'true');
          if (a.wait) await page.locator(a.wait).first().waitFor();
          await page.waitForLoadState('networkidle');
          if (a.click) { await page.locator(a.click).first().click(); }
          await page.waitForTimeout(a.delay);
          const file = path.join(a.out, `${a.name}-${width}-${theme}.png`);
          await page.screenshot({ path: file, fullPage: !a.viewportOnly, animations: 'disabled' });
          console.log(file);
          if (a.split > 0 && !a.viewportOnly) {
            const total = await page.evaluate(() => document.documentElement.scrollHeight);
            for (let i = 0, y = 0; y < total; i++, y += a.split) {
              const part = path.join(a.out, `${a.name}-${width}-${theme}-${i}.png`);
              await page.screenshot({ path: part, fullPage: true, clip: { x: 0, y, width, height: Math.min(a.split, total - y) }, animations: 'disabled' });
              console.log(part);
            }
          }
          if (problems.length) { failed = true; console.error(`  problems at ${width}px ${theme}:\n    ` + problems.join('\n    ')); }
        } finally {
          await context.close();
          await stub.stop();
        }
      }
    }
  } finally {
    await browser.close();
  }
  process.exit(failed ? 1 : 0);
})().catch((e) => { console.error(e); process.exit(1); });
