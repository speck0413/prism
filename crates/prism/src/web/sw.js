// Prism's service worker: notifications, and the share target. It caches no page (the page always
// comes from the computer); a share is held only until the app has read it. A push carries {kind, title, body, url, tag}, encrypted end to end; tapping the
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

// Share target: the phone's Share sheet sends a multipart POST to /share. The worker keeps the
// files and text under a new id (nothing leaves the phone), and sends the app to /?share=<id>,
// where the person picks the chat. The app deletes the share once it has read it; one it never
// read (the app was closed) is removed by the next share after a day.
const SHARES = 'prism-share';
const SHARE_KEEP_MS = 24 * 60 * 60 * 1000;
async function pruneShares(cache) {
  for (const req of await cache.keys()) {
    if (!req.url.endsWith('/meta')) continue;
    try {
      const meta = await (await cache.match(req)).json();
      if (Date.now() - meta.at > SHARE_KEEP_MS) {
        const base = req.url.slice(0, -'meta'.length);
        for (const k of await cache.keys()) if (k.url.startsWith(base)) await cache.delete(k);
      }
    } catch (x) { await cache.delete(req); }
  }
}
async function takeShare(request) {
  const back = (id) => Response.redirect(`${self.location.origin}/?share=${id}`, 303);
  try {
    const form = await request.formData();
    const id = (self.crypto.randomUUID ? self.crypto.randomUUID() : String(Date.now()) + Math.random().toString(16).slice(2)).replace(/[^a-z0-9-]/gi, '');
    const files = form.getAll('files').filter((f) => typeof f !== 'string' && f.size > 0);
    const word = (k) => { const v = form.get(k); return typeof v === 'string' ? v : ''; };
    const cache = await caches.open(SHARES);
    await pruneShares(cache);
    for (let i = 0; i < files.length; i++) {
      await cache.put(`${self.location.origin}/__share/${id}/${i}`, new Response(files[i], { headers: { 'content-type': files[i].type || 'application/octet-stream' } }));
    }
    const meta = { at: Date.now(), title: word('title'), text: word('text'), url: word('url'), files: files.map((f) => ({ name: f.name, type: f.type })) };
    await cache.put(`${self.location.origin}/__share/${id}/meta`, new Response(JSON.stringify(meta), { headers: { 'content-type': 'application/json' } }));
    return back(id);
  } catch (x) {
    return back('lost');
  }
}
self.addEventListener('fetch', (e) => {
  const u = new URL(e.request.url);
  if (e.request.method === 'POST' && u.origin === self.location.origin && u.pathname === '/share') e.respondWith(takeShare(e.request));
});
