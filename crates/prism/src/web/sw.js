// Prism's service worker: only notifications. It caches nothing (the page always comes from the
// computer). A push carries {kind, title, body, url, tag}, encrypted end to end; tapping the
// notification opens `url` (a path of this app) in the app that is open, or opens the app.
'use strict';

self.addEventListener('install', () => self.skipWaiting());
self.addEventListener('activate', (e) => e.waitUntil(self.clients.claim()));

self.addEventListener('push', (e) => {
  let d = {};
  try { d = e.data ? e.data.json() : {}; } catch (x) { d = { body: e.data ? e.data.text() : '' }; }
  const title = d.title || 'Prism';
  e.waitUntil(self.registration.showNotification(title, {
    body: d.body || '',
    tag: d.tag || undefined,
    renotify: !!d.tag,
    icon: '/icon-180.png',
    badge: '/icon-180.png',
    data: { url: d.url || '/', kind: d.kind || '' },
  }));
});

// Only a path of this app is opened, never another site.
function target(url) {
  try {
    const u = new URL(url || '/', self.location.origin);
    return u.origin === self.location.origin ? u.href : self.location.origin + '/';
  } catch (x) {
    return self.location.origin + '/';
  }
}

async function openIt(url) {
  const list = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
  const mine = list.find((c) => c.url.startsWith(self.location.origin));
  if (mine) {
    mine.postMessage({ type: 'open', url });
    try { await mine.focus(); } catch (x) { /* focus needs the tap; the message is enough */ }
    return mine;
  }
  return self.clients.openWindow(url);
}

self.addEventListener('notificationclick', (e) => {
  e.notification.close();
  const done = openIt(target(e.notification.data && e.notification.data.url));
  try { e.waitUntil(done); } catch (x) { /* a test's synthetic event cannot wait */ }
});
