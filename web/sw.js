// Ether's service worker: it keeps the app shell, so the app opens when no
// node is on. The build (vite.config.ts) fills in SHELL and VERSION.
//
// Rules:
// - The shell (index.html and the hashed assets) is kept at install. A new build has a new VERSION, and the old copy goes.
// - A page load asks the network first, and takes the kept index.html only
//   when no node answers.
// - The API (/api/, /gw/) and the downloads (/get/) never go through this
//   worker's cache. The read-only copy of the data is the query cache that the app keeps itself,
//   so an old answer is never shown as a live one.
// - /version.json (the build id the app checks for a new build) and
//   /cdn-cgi/ (a sign-in proxy such as Cloudflare Access) are never kept or
//   answered here either.
// - The manifest and the icons are never kept here: an owner can change the
//   colors of the logo, and the node draws them (crates/ether/src/logo.rs).
// - A page load that the network answers with a redirect (a sign-in proxy
//   whose session ran out) gets that redirect as it is, so the browser goes to
//   the sign-in page; the kept page is only for no answer at all.
// - A new worker takes over at once (skipWaiting, clients.claim). The app
//   reloads itself for the new build only after that (src/pwa/updater.ts).
// - A notification (crates/ether-notifications) shows its text, and a tap opens
//   its page. Safari can show the same message with no script.

const VERSION = '__VERSION__';
const SHELL = __SHELL__;
const CACHE = `ether-shell-${VERSION}`;
const BYPASS = ['/api/', '/gw/', '/get/', '/cdn-cgi/', '/version.json', '/manifest.webmanifest', '/icon', '/favicon', '/apple-touch-icon'];

self.addEventListener('install', (event) => {
  event.waitUntil(
    caches
      .open(CACHE)
      .then((c) => c.addAll(SHELL.map((u) => new Request(u, { cache: 'reload' }))))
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
  if (BYPASS.some((p) => url.pathname.startsWith(p))) return;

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

const windows = () => self.clients.matchAll({ type: 'window', includeUncontrolled: true });

// Safari takes the permission away when a push shows nothing.
const mustShow = /AppleWebKit/.test(self.navigator.userAgent) && !/Chrome|Chromium/.test(self.navigator.userAgent);

self.addEventListener('push', (event) => {
  let n;
  try {
    n = event.data.json().notification;
  } catch {
    n = { title: 'Ether', body: 'Something needs you.', navigate: '/inbox', tag: 'ether' };
  }
  event.waitUntil(
    windows().then((open) => {
      const badge = Number(n.app_badge);
      const work = [];
      if (n.app_badge !== undefined && self.navigator.setAppBadge) work.push(self.navigator.setAppBadge(badge).catch(() => undefined));
      // The person looks at Ether now: the page shows it itself.
      const looks = open.some((c) => c.focused) && !mustShow && n.tag !== 'test';
      if (!looks) {
        work.push(
          self.registration.showNotification(n.title, {
            body: n.body,
            tag: n.tag,
            icon: '/icon-192.png',
            data: { navigate: n.navigate },
          }),
        );
      }
      return Promise.all(work);
    }),
  );
});

self.addEventListener('notificationclick', (event) => {
  event.notification.close();
  const url = new URL(event.notification.data?.navigate || '/inbox', self.location.origin);
  const path = url.pathname + url.search;
  event.waitUntil(
    windows().then(async (open) => {
      const page = open.find((c) => c.focused) || open[0];
      if (!page) return self.clients.openWindow(path);
      // The app moves to the page itself, so nothing that is typed is lost.
      page.postMessage({ type: 'ether-open', path });
      return page.focus().catch(() => undefined);
    }),
  );
});

// The browser changed the address: tell the node, or this device gets nothing
// until Ether is opened (src/pwa/push.ts does it then).
self.addEventListener('pushsubscriptionchange', (event) => {
  const options = event.oldSubscription?.options;
  if (!options && !event.newSubscription) return;
  event.waitUntil(
    (async () => {
      const sub = event.newSubscription || (await self.registration.pushManager.subscribe(options));
      const { endpoint, keys } = sub.toJSON();
      await fetch('/api/v1/me/push', {
        method: 'PUT',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ endpoint, p256dh: keys.p256dh, auth: keys.auth, origin: self.location.origin }),
      });
    })(),
  );
});
