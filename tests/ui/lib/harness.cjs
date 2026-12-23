'use strict';
// Browser harness: one Chromium per test file, a fresh stub API and browser context per test.
// Every test fails on an uncaught page error or a console error. The only console messages
// tolerated are Chromium's own network log lines ("Failed to load resource: the server responded
// with a status of N") for statuses the test declares it provokes on purpose (`allowHttp`).

const assert = require('node:assert/strict');
const { chromium } = require('playwright');
const { Stub } = require('./stub-server.cjs');

let browser;
async function getBrowser() {
  if (!browser) browser = await chromium.launch({ headless: true });
  return browser;
}
async function closeBrowser() { if (browser) await browser.close(); browser = null; }

/**
 * Run `fn({page, stub, problems})` against a fresh stub.
 * options: stub (Stub options), allowHttp (array of statuses whose network log lines are expected),
 * login (uid to log in through the API before loading the page), hash (initial route),
 * dialogs ('accept' | 'dismiss' | function: native window dialogs only; the app's own dialogs are
 * DOM, drive them with roles), clock (install fake timers before load), viewport ({width, height}),
 * colorScheme ('light' | 'dark'), allowConsole (RegExps of console errors a test provokes on purpose,
 * e.g. /ERR_FAILED/ for a request it aborts with page.route), context (extra Playwright context
 * options, e.g. { hasTouch: true } or { forcedColors: 'active' }), fixedTime (a date the page's
 * Date.now() and new Date() answer, from before load; timers keep running: the meal plan's weeks).
 */
// How long a wait may take before it fails, in ms: 5 s, or UI_TEST_TIMEOUT_MS (CI sets 15 s, as
// a 2-core runner sometimes needs more than 5 s for a step). A wait that succeeds returns at once.
const WAIT_MS = Number(process.env.UI_TEST_TIMEOUT_MS) || 5000;

async function withPage(options, fn) {
  const stub = await new Stub(options.stub || {}).start();
  const b = await getBrowser();
  const context = await b.newContext({ baseURL: stub.url, viewport: options.viewport || { width: 1280, height: 800 }, colorScheme: options.colorScheme || 'light', ...(options.context || {}) });
  const page = await context.newPage();
  page.setDefaultTimeout(options.timeout || WAIT_MS);
  const problems = [];
  const allow = new Set((options.allowHttp || []).map(String));
  page.on('pageerror', (e) => problems.push('pageerror: ' + (e.stack || e.message)));
  page.on('console', (msg) => {
    if (msg.type() !== 'error') return;
    const t = msg.text();
    const m = t.match(/^Failed to load resource: the server responded with a status of (\d+)/);
    if (m && allow.has(m[1])) return;
    if ((options.allowConsole || []).some((re) => re.test(t))) return;
    problems.push('console.error: ' + t);
  });
  page.on('dialog', async (d) => {
    const h = options.dialogs || 'accept';
    if (typeof h === 'function') return h(d);
    if (h === 'accept') await d.accept(); else await d.dismiss();
  });
  // Chromium does not report unhandled promise rejections as page errors; surface them.
  await page.addInitScript(() => {
    window.addEventListener('unhandledrejection', (e) => {
      const r = e.reason;
      console.error('unhandledrejection: ' + (r && r.stack ? r.stack : String(r)));
    });
  });
  if (options.clock) await page.clock.install();
  if (options.fixedTime) await page.clock.setFixedTime(new Date(options.fixedTime));
  try {
    if (options.login) {
      // a local account (`opts.accounts`, which the server tries first) or a directory user (`opts.users`)
      const password = (stub.accounts.get(String(options.login).toLowerCase()) || {}).password ?? stub.opts.users[options.login];
      const r = await context.request.post('/api/login', { data: { uid: options.login, password } });
      assert.equal(r.status(), 200);
    }
    await page.goto('/' + (options.hash || ''));
    // main.js sets data-ready once the session is known and the first route has started
    await page.waitForFunction(() => document.documentElement.dataset.ready === 'true');
    try {
      await fn({ page, stub, problems, context });
    } catch (e) {
      if (problems.length) {
        const extra = '\nPage problems seen:\n  ' + problems.join('\n  ');
        e.message += extra;
        if (e.stack) e.stack += extra;
      }
      throw e;
    }
    // let pending timers/promises settle so late errors are seen
    await page.waitForTimeout(50);
    assert.deepEqual(problems, [], 'page errors or console errors');
  } finally {
    await context.close();
    await stub.stop();
  }
}

/** Wait until the stub has seen `n` requests matching method + exact path (or RegExp). */
async function waitForRequests(stub, method, pathOrRe, n = 1, timeout = WAIT_MS) {
  const t0 = Date.now();
  const match = (r) => r.method === method && (pathOrRe instanceof RegExp ? pathOrRe.test(r.path) : r.path === pathOrRe);
  while (Date.now() - t0 < timeout) {
    const got = stub.log.filter(match);
    if (got.length >= n) return got;
    await new Promise((r) => setTimeout(r, 20));
  }
  throw new Error(`timed out waiting for ${n} x ${method} ${pathOrRe}; saw: ${stub.log.map((r) => r.method + ' ' + r.path).join(', ')}`);
}

module.exports = { withPage, closeBrowser, waitForRequests, assert };
