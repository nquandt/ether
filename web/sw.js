// Ether's service worker: it keeps the app shell, so the app opens when no
// node is on. The build (vite.config.ts) fills in SHELL and VERSION.
//
// Rules:
// - The shell (index.html, the hashed assets, the manifest and icons) is
//   kept at install. A new build has a new VERSION, and the old copy goes.
// - A page load asks the network first, and takes the kept index.html only
//   when no node answers.
// - The API (/api/, /gw/) never goes through this worker's cache. The
//   read-only copy of the data is the query cache that the app keeps itself,
//   so an old answer is never shown as a live one.

const VERSION = '__VERSION__';
const SHELL = __SHELL__;
const CACHE = `ether-shell-${VERSION}`;

self.addEventListener('install', (event) => {
  event.waitUntil(
    caches
      .open(CACHE)
      .then((c) => c.addAll(SHELL))
      .then(() => self.skipWaiting()),
  );
});

self.addEventListener('activate', (event) => {
  event.waitUntil(
    caches
      .keys()
      .then((keys) => Promise.all(keys.filter((k) => k.startsWith('ether-shell-') && k !== CACHE).map((k) => caches.delete(k))))
      .then(() => self.clients.claim()),
  );
});

self.addEventListener('fetch', (event) => {
  const req = event.request;
  if (req.method !== 'GET') return;
  const url = new URL(req.url);
  if (url.origin !== self.location.origin) return;
  if (url.pathname.startsWith('/api/') || url.pathname.startsWith('/gw/')) return;

  if (req.mode === 'navigate') {
    // Network first: a node that answers serves the newest page. No answer,
    // or a proxy in front of the node that answers 502 or 504: the kept page.
    const kept = () => caches.match('/', { cacheName: CACHE });
    event.respondWith(
      fetch(req)
        .then((r) => (r.status === 502 || r.status === 504 ? kept().then((k) => k || r) : r))
        .catch(() => kept().then((k) => k || Response.error())),
    );
    return;
  }
  // The shell files have fixed names per build: the kept copy is the right one.
  event.respondWith(caches.match(req, { cacheName: CACHE }).then((r) => r || fetch(req)));
});
