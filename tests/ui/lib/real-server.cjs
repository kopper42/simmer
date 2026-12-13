'use strict';
// Harness for the browser tests that run against the REAL recipe server (examples/ui_server.rs):
// the real router and auth gate, the dev Postgres and a throwaway bare repository, started fresh
// for every test. Started through dev/cargo.sh (a Rust container on the dev network); the
// server prints the address the docker host can reach.
//
// Environment: RECIPE_CARGO (default: <repo>/../dev/cargo.sh, i.e. the shared dev script),
// DEV_DB (default dev_glue). The first start compiles the example (several minutes).

const assert = require('node:assert/strict');
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const net = require('node:net');
const { chromium } = require('playwright');

const TOP = path.resolve(__dirname, '../../..');
function cargoScript() {
  if (process.env.RECIPE_CARGO) return process.env.RECIPE_CARGO;
  for (const c of [path.resolve(TOP, 'dev/cargo.sh'), path.resolve(TOP, '../../dev/cargo.sh')]) {
    if (fs.existsSync(c)) return c;
  }
  return null;
}
const available = () => !!cargoScript();

/** Start examples/ui_server.rs. `args` go to the server (e.g. `['--image-gen', 'sd-test']`). */
async function startServer(timeoutMs = 15 * 60 * 1000, { args = [] } = {}) {
  const child = spawn(cargoScript(), ['run', '-q', '--example', 'ui_server', ...(args.length ? ['--', ...args] : [])], {
    cwd: TOP, env: { ...process.env, DEV_DB: process.env.DEV_DB || 'dev_glue' }, stdio: ['ignore', 'pipe', 'pipe'],
  });
  let log = '';
  child.stderr.on('data', (d) => { log += d; if (log.length > 200000) log = log.slice(-100000); });
  const url = await new Promise((resolve, reject) => {
    let out = '';
    const t = setTimeout(() => reject(new Error('ui_server did not start in time:\n' + log.slice(-4000))), timeoutMs);
    child.stdout.on('data', (d) => {
      out += d;
      const m = out.match(/UI_SERVER_READY (http:\/\/\S+)/);
      if (m) { clearTimeout(t); resolve(m[1]); }
    });
    child.on('exit', (code) => { clearTimeout(t); reject(new Error(`ui_server exited (${code}):\n` + log.slice(-4000))); });
  });
  const post = async (p, body) => {
    const r = await fetch(url + p, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body || {}) });
    const j = await r.json().catch(() => null);
    if (!r.ok) throw new Error(`${p}: ${r.status} ${JSON.stringify(j)}`);
    return j;
  };
  const stop = async () => {
    try { await fetch(url + '/__test/shutdown', { method: 'POST' }); } catch {}
    await new Promise((r) => { if (child.exitCode != null) return r(); child.once('exit', r); setTimeout(() => { child.kill('SIGKILL'); r(); }, 5000); });
  };
  return { url, post, stop, log: () => log };
}

/** A TCP forward from a free port on 127.0.0.1 to the server: `{ url, close }`. */
function forward(target) {
  const to = new URL(target);
  const socks = new Set();
  const srv = net.createServer((a) => {
    const b = net.connect(Number(to.port), to.hostname);
    for (const s of [a, b]) { socks.add(s); s.on('close', () => socks.delete(s)); s.on('error', () => { a.destroy(); b.destroy(); }); }
    a.pipe(b); b.pipe(a);
  });
  return new Promise((resolve, reject) => {
    srv.on('error', reject);
    srv.listen(0, '127.0.0.1', () => resolve({ url: `http://127.0.0.1:${srv.address().port}`, close: () => { for (const s of socks) s.destroy(); srv.close(); } }));
  });
}

let browser;
async function getBrowser() {
  if (!browser) browser = await chromium.launch({ headless: true });
  return browser;
}
async function closeBrowser() { if (browser) await browser.close(); browser = null; }

/**
 * Run `fn({ page, server, writes, context })` against a fresh real server, logged in as `alice`.
 * `writes` records every mutation request the page sent and its response:
 * { method, path, headers, body, status, response }.
 * options: allowHttp (statuses whose Chromium network log lines are expected), allowConsole
 * (RegExps of console errors a test provokes on purpose, e.g. /ERR_CONNECTION_RESET/), hash, timeout,
 * serverArgs (command-line arguments of ui_server, e.g. `['--image-gen', 'sd-test']`), before
 * (`async (server) => {}`, run before the page is opened, e.g. to start the picture service),
 * secure (true: the page is opened through a forward on 127.0.0.1, which browsers treat as a
 * secure address, so the page may register its service worker; the test server has no https).
 */
async function withRealPage(options, fn) {
  const server = await startServer(undefined, { args: options.serverArgs || [] });
  const local = options.secure ? await forward(server.url) : null;
  const b = await getBrowser();
  const context = await b.newContext({ baseURL: local ? local.url : server.url });
  const page = await context.newPage();
  page.setDefaultTimeout(options.timeout || 20000);
  const problems = [];
  const allow = new Set((options.allowHttp || []).map(String));
  page.on('pageerror', (e) => problems.push('pageerror: ' + (e.stack || e.message)));
  page.on('console', (msg) => {
    if (msg.type() !== 'error') return;
    const m = msg.text().match(/^Failed to load resource: the server responded with a status of (\d+)/);
    if (m && allow.has(m[1])) return;
    if ((options.allowConsole || []).some((re) => re.test(msg.text()))) return;
    problems.push('console.error: ' + msg.text());
  });
  page.on('dialog', (d) => d.accept());
  const writes = [];
  page.on('response', async (resp) => {
    const req = resp.request();
    const u = new URL(req.url());
    if (['GET', 'HEAD'].includes(req.method()) || !u.pathname.startsWith('/api/recipes') || u.pathname === '/api/recipes/preview') return;
    let body = null, response = null;
    try { body = JSON.parse(req.postData() || 'null'); } catch {}
    try { response = await resp.json(); } catch {}
    writes.push({ method: req.method(), path: u.pathname + u.search, headers: req.headers(), body, status: resp.status(), response });
  });
  try {
    if (options.before) await options.before(server);
    const r = await context.request.post('/__test/login', { data: { uid: 'alice' } });
    assert.equal(r.status(), 200);
    await page.goto('/' + (options.hash || ''));
    await page.waitForFunction(() => document.documentElement.dataset.ready === 'true' && document.querySelector('#account')?.dataset.user === 'alice');
    try {
      await fn({ page, server, writes, context });
    } catch (e) {
      const extra = (problems.length ? '\nPage problems seen:\n  ' + problems.join('\n  ') : '') + '\nServer log tail:\n' + server.log().slice(-3000);
      e.message += extra;
      throw e;
    }
    await page.waitForTimeout(50);
    assert.deepEqual(problems, [], 'page errors or console errors');
  } finally {
    await context.close();
    if (local) local.close();
    await server.stop();
  }
}

module.exports = { withRealPage, closeBrowser, available, startServer, assert };
