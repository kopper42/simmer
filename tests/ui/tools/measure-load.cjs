'use strict';
// Page-load measurement against the REAL server (examples/ui_server.rs, see lib/real-server.cjs):
// for a cold load (fresh browser profile) and a warm reload of `#/` and of `#/r/<id>`, the
// requests the page made (static = `/` and `/assets/*`, api = `/api/*`, images = `/images/*`),
// the bytes transferred over the network (encoded body plus headers; a memory or disk cache hit
// counts as a request served from cache, not as a network request), the depth of the JavaScript
// module waterfall (longest chain of script requests, each started by the one before it) and the
// time to first content (ms from navigation start until the page shows its content), with and
// without a simulated slow network.
//
//   node tests/ui/tools/measure-load.cjs [--runs 3] [--rtt 80] [--kbps 10000] [--anon] [--json FILE]
//
// Environment as for run-real.sh (DEV_DB, RECIPE_CARGO). Logged in as alice unless --anon.

const { chromium } = require('playwright');
const { startServer } = require('../lib/real-server.cjs');

const argv = process.argv.slice(2);
const opt = (name, dflt) => { const i = argv.indexOf(name); return i >= 0 ? argv[i + 1] : dflt; };
const RUNS = Number(opt('--runs', 3));
const RTT = Number(opt('--rtt', 80));
const KBPS = Number(opt('--kbps', 10000));
const ANON = argv.includes('--anon');
const JSON_OUT = opt('--json', null);

const CONTENT = {
  home: '.recipe-card, .recipe-row, .home-results .empty-state',
  recipe: 'h1.recipe-title',
};

function kind(url) {
  const u = new URL(url);
  if (u.pathname === '/' || u.pathname.startsWith('/assets/')) return 'static';
  if (u.pathname.startsWith('/api/')) return 'api';
  if (u.pathname.startsWith('/images/')) return 'images';
  return 'other';
}

async function measure(browser, base, hash, which, { slow }) {
  const context = await browser.newContext({ baseURL: base });
  if (!ANON) {
    const r = await context.request.post('/__test/login', { data: { uid: 'alice' } });
    if (r.status() !== 200) throw new Error('login failed');
  }
  const page = await context.newPage();
  await page.addInitScript((sel) => {
    const t = () => {
      if (window.__firstContent == null && document.querySelector(sel)) window.__firstContent = performance.now();
    };
    new MutationObserver(t).observe(document, { childList: true, subtree: true });
  }, CONTENT[which]);
  const cdp = await context.newCDPSession(page);
  await cdp.send('Network.enable');
  if (slow) {
    await cdp.send('Network.emulateNetworkConditions', { offline: false, latency: RTT, downloadThroughput: KBPS * 1024 / 8, uploadThroughput: KBPS * 1024 / 8 });
  }
  const out = {};
  for (const phase of ['cold', 'warm']) {
    const reqs = new Map();
    const onReq = (e) => {
      if (e.request.url.startsWith('data:')) return;
      reqs.set(e.requestId, { url: e.request.url, type: e.type, initiator: e.initiator, bytes: 0, cached: false, status: 0 });
    };
    const onResp = (e) => { const r = reqs.get(e.requestId); if (r) { r.status = e.response.status; if (e.response.fromDiskCache || e.response.fromServiceWorker) r.cached = true; } };
    const onCache = (e) => { const r = reqs.get(e.requestId); if (r) r.cached = true; };
    const onDone = (e) => { const r = reqs.get(e.requestId); if (r) r.bytes = e.encodedDataLength; };
    // the status on the wire (Chromium reports a revalidated page as 200 from its cache)
    const onExtra = (e) => { const r = reqs.get(e.requestId); if (r) r.wire = e.statusCode; };
    cdp.on('Network.requestWillBeSent', onReq);
    cdp.on('Network.responseReceived', onResp);
    cdp.on('Network.requestServedFromCache', onCache);
    cdp.on('Network.loadingFinished', onDone);
    cdp.on('Network.responseReceivedExtraInfo', onExtra);
    if (phase === 'cold') await page.goto('/' + hash);
    else await page.reload();
    await page.waitForSelector(CONTENT[which], { timeout: 60000 });
    await page.waitForLoadState('networkidle');
    await page.waitForTimeout(300);
    const firstContent = await page.evaluate(() => window.__firstContent);
    cdp.off('Network.requestWillBeSent', onReq);
    cdp.off('Network.responseReceived', onResp);
    cdp.off('Network.requestServedFromCache', onCache);
    cdp.off('Network.loadingFinished', onDone);
    cdp.off('Network.responseReceivedExtraInfo', onExtra);
    const list = [...reqs.values()];
    const sum = { static: { net: 0, cached: 0, bytes: 0, s304: 0 }, api: { net: 0, cached: 0, bytes: 0, s304: 0 }, images: { net: 0, cached: 0, bytes: 0, s304: 0 }, other: { net: 0, cached: 0, bytes: 0, s304: 0 } };
    for (const r of list) {
      const s = sum[kind(r.url)];
      if (r.cached) s.cached++; else { s.net++; s.bytes += r.bytes; if ((r.wire || r.status) === 304) s.s304++; }
    }
    // module waterfall: depth of each script request = 1 + depth of the script that started it
    const depth = new Map();
    const scripts = list.filter((r) => r.type === 'Script');
    const depthOf = (url, seen = new Set()) => {
      if (depth.has(url)) return depth.get(url);
      if (seen.has(url)) return 0;
      seen.add(url);
      const r = scripts.find((x) => x.url === url);
      let d = 1;
      const parent = r && r.initiator && (r.initiator.url || (r.initiator.stack && r.initiator.stack.callFrames && r.initiator.stack.callFrames[0] && r.initiator.stack.callFrames[0].url));
      if (parent && parent !== url && scripts.some((x) => x.url === parent)) d = 1 + depthOf(parent, seen);
      depth.set(url, d);
      return d;
    };
    let maxDepth = 0;
    for (const s of scripts) maxDepth = Math.max(maxDepth, depthOf(s.url));
    out[phase] = { sum, scripts: scripts.length, maxDepth, firstContent: firstContent == null ? null : Math.round(firstContent), urls: list.map((r) => `${r.cached ? 'cache' : (r.wire || r.status)} ${r.bytes} ${new URL(r.url).pathname}${new URL(r.url).search}`) };
  }
  await context.close();
  return out;
}

const median = (xs) => { const v = xs.filter((x) => x != null).sort((a, b) => a - b); return v.length ? v[Math.floor(v.length / 2)] : null; };

(async () => {
  const server = await startServer();
  const browser = await chromium.launch({ headless: true });
  const results = {};
  try {
    const ctx = await browser.newContext({ baseURL: server.url });
    await ctx.request.post('/__test/login', { data: { uid: 'alice' } });
    const list = await (await ctx.request.get('/api/recipes?limit=1')).json();
    await ctx.close();
    const id = list.recipes[0].id;
    for (const [which, hash] of [['home', '#/'], ['recipe', '#/r/' + encodeURIComponent(id)]]) {
      for (const slow of [false, true]) {
        const runs = [];
        for (let i = 0; i < RUNS; i++) runs.push(await measure(browser, server.url, hash, which, { slow }));
        const key = `${which}${slow ? ` (${RTT} ms RTT, ${KBPS} kbit/s)` : ''}`;
        results[key] = {};
        for (const phase of ['cold', 'warm']) {
          const r0 = runs[0][phase];
          results[key][phase] = {
            static_net: r0.sum.static.net, static_304: r0.sum.static.s304, static_cached: r0.sum.static.cached, static_bytes: r0.sum.static.bytes,
            api_net: r0.sum.api.net, api_bytes: r0.sum.api.bytes, images_net: r0.sum.images.net, images_cached: r0.sum.images.cached, images_bytes: r0.sum.images.bytes,
            scripts: r0.scripts, module_depth: r0.maxDepth,
            first_content_ms_median: median(runs.map((r) => r[phase].firstContent)),
            first_content_ms_all: runs.map((r) => r[phase].firstContent),
            urls: r0.urls,
          };
        }
      }
    }
  } finally {
    await browser.close();
    await server.stop();
  }
  const table = [];
  for (const [k, v] of Object.entries(results)) {
    for (const phase of ['cold', 'warm']) {
      const r = v[phase];
      table.push({ load: `${k} ${phase}`, 'static net': r.static_net, 'of them 304': r.static_304, 'static cache': r.static_cached, 'static KB': (r.static_bytes / 1024).toFixed(1),
        'api': r.api_net, 'api KB': (r.api_bytes / 1024).toFixed(1), 'img net': r.images_net, 'img cache': r.images_cached, 'scripts': r.scripts, 'depth': r.module_depth, 'content ms': r.first_content_ms_median });
    }
  }
  console.table(table);
  if (JSON_OUT) require('node:fs').writeFileSync(JSON_OUT, JSON.stringify(results, null, 2));
})().catch((e) => { console.error(e); process.exit(1); });
