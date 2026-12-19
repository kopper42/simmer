// The service worker of Simmer: it keeps the page and its scripts and styles, so the app opens
// where the server cannot be reached (a phone in a shop; docs/SHOPPING_LISTS.md section 8a). It
// keeps nothing else: no recipe, no picture, no answer of the API. The shopping lists are kept by
// the page itself (static/assets/js/core/offline.js).
//
// This file is a template. build.rs writes the line marked @simmer-build for the build (the stub
// server of tests/ui does the same with unversioned addresses), and the server answers GET /sw.js
// with the result only while `[shopping] offline` is on. While it is off, GET /sw.js answers
// static/sw-off.js, which removes this worker and what it kept.
//
// - `shell` names this worker's cache. It is made from the asset version and the page's digest,
//   so a change to any script, style or the page gives a new worker and a new cache.
// - `assets` is the asset version alone: what an open page compares with its own.
// - `precache` is every address the page can ask for: `/`, the styles, every script (views are
//   loaded on demand, so all of them), the icons and the manifest.

'use strict';

const BUILD = { shell: 'template', assets: 'template', precache: ['/'] }; // @simmer-build

const PREFIX = 'simmer-shell-';
const CACHE = PREFIX + BUILD.shell;
/** How long the page at `/` may take to arrive before the kept copy is shown (ms). */
const PAGE_TIMEOUT_MS = 1200;

/**
 * A versioned address (`/assets/v/<version>/...`) never changes, so the copy the browser fetched
 * for the page a moment ago will do; anything else (`/`, an unversioned address) is checked with
 * the server.
 */
const fetchMode = (url) => (url.startsWith('/assets/v/') ? 'default' : 'no-cache');

// Every file, or none: one file that cannot be fetched fails the install, and the worker that
// was there before (with its complete cache) stays.
self.addEventListener('install', (event) => {
  event.waitUntil((async () => {
    try {
      const cache = await caches.open(CACHE);
      await Promise.all(BUILD.precache.map(async (url) => {
        const res = await fetch(new Request(url, { cache: fetchMode(url), credentials: 'same-origin' }));
        if (!res.ok) throw new Error(`${url} answered ${res.status}`);
        await cache.put(url, res);
      }));
    } catch (e) {
      await caches.delete(CACHE);
      throw e;
    }
    await self.skipWaiting();
  })());
});

// Take over at once, drop the caches of earlier builds, and tell the open pages which build this
// is: a page of another build then says "Simmer was updated" (core/offline.js).
self.addEventListener('activate', (event) => {
  event.waitUntil((async () => {
    for (const name of await caches.keys()) {
      if (name.startsWith(PREFIX) && name !== CACHE) await caches.delete(name);
    }
    await self.clients.claim();
    const pages = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
    for (const page of pages) page.postMessage({ type: 'simmer-shell', shell: BUILD.shell, assets: BUILD.assets });
  })());
});

/**
 * The kept copy of an address, or undefined. It does not open the cache: that would make it
 * again after the page removed it (offline use switched off, core/offline.js).
 */
function kept(key) {
  return caches.match(key, { cacheName: CACHE, ignoreVary: true });
}

/** `/`: the network first; the kept page when no answer comes in time, or the server fails. */
async function page(request) {
  const copy = await kept('/');
  if (!copy) return fetch(request);
  return new Promise((resolve) => {
    let done = false;
    const use = (res) => { if (!done) { done = true; clearTimeout(timer); resolve(res); } };
    const timer = setTimeout(() => use(copy), PAGE_TIMEOUT_MS);
    fetch(request).then((res) => use(res.status >= 500 ? copy : res), () => use(copy));
  });
}

/** A script, a style, an icon: the kept copy, else the network. */
async function asset(request) {
  return (await kept(request)) || fetch(request);
}

// Only GET `/` and GET `/assets/...` are answered here. Everything else (the API, pictures, MCP,
// every request that changes something) goes to the network untouched. A handler that fails
// falls back to the network.
self.addEventListener('fetch', (event) => {
  const request = event.request;
  if (request.method !== 'GET') return;
  let url;
  try { url = new URL(request.url); } catch { return; }
  if (url.origin !== self.location.origin) return;
  let handler = null;
  if (url.pathname === '/') handler = page;
  else if (url.pathname.startsWith('/assets/')) handler = asset;
  if (!handler) return;
  event.respondWith(handler(request).catch(() => fetch(request)));
});
