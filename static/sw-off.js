// What GET /sw.js answers while `[shopping] offline` is off (the default), and while the server
// is being set up: a worker that removes itself and everything the real one (static/sw.js) and
// the page kept. A browser that registered the real worker asks for /sw.js again when the page
// is next opened, gets this one, and is clean afterwards. It answers no request.

'use strict';

self.addEventListener('install', () => { self.skipWaiting(); });

self.addEventListener('activate', (event) => {
  event.waitUntil((async () => {
    for (const name of await caches.keys()) {
      if (name.startsWith('simmer-shell-')) await caches.delete(name);
    }
    // the lists the page kept (core/offline.js); not waited for: an open page may hold it
    try { self.indexedDB.deleteDatabase('simmer-offline'); } catch { /* nothing to remove */ }
    await self.registration.unregister();
  })());
});
