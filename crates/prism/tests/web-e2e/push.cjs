// Settings > Notifications and web push end to end, at phone size (see run.sh). Chromium has no
// push service here, so the page's PushManager is a stand-in that makes a real P-256 key pair and
// points at a push service stub in this script; everything after that is real: the page
// subscribes through /api/push, Prism encrypts (RFC 8291) and signs (VAPID, RFC 8292) each message
// and posts it to the stub, which decrypts it with the browser's private key and checks the
// signature. The decrypted message is then delivered to the real service worker (DevTools
// protocol), which shows it; a tap on it opens what it is about.
//   1. iPhone Safari, not on the Home Screen: the "add to Home Screen" hint.
//   2. A plain-HTTP page: "Notifications need the Tailscale (HTTPS) address".
//   3. The Home Screen app: turn on, the switches, Send test, a run that needs you, the tap.
const { chromium, devices } = require('playwright');
const { enter } = require('./enter.cjs');
const { spawn } = require('child_process');
const crypto = require('crypto');
const http = require('http');
const path = require('path');
const fs = require('fs');

const BIN = process.env.PRISM_BIN;
const ROOT = process.env.PUSH_ROOT;
const SHOTS = process.env.PUSH_SHOTS;
const D = process.env.PRISM_TEST_DIR;

let n = 0;
async function shot(page, name, el) {
  n += 1;
  const file = path.join(SHOTS, `${String(n).padStart(2, '0')}-${name}.png`);
  if (el) await el.evaluate((e) => e.scrollIntoView({ block: 'start' }));
  await page.screenshot({ path: file });
  console.log('shot', file);
}
function check(cond, what) {
  if (!cond) throw new Error('failed: ' + what);
  console.log('ok', what);
}

// ------------------------------------------------------------------ the push service stub
const posts = [];
const waiting = [];
function nextPost(ms = 60000) {
  if (posts.length) return Promise.resolve(posts.shift());
  return new Promise((resolve, reject) => {
    const t = setTimeout(() => reject(new Error('no push arrived')), ms);
    waiting.push((p) => { clearTimeout(t); resolve(p); });
  });
}
const stub = http.createServer((req, res) => {
  const chunks = [];
  req.on('data', (c) => chunks.push(c));
  req.on('end', () => {
    res.writeHead(201); res.end();
    const p = { path: req.url, headers: req.headers, body: Buffer.concat(chunks) };
    const w = waiting.shift();
    if (w) w(p); else posts.push(p);
  });
});

// RFC 8291 from the receiving side: the browser's private key and auth secret.
function decrypt(body, jwk, authB64) {
  const salt = body.subarray(0, 16);
  const idlen = body[20];
  const asPub = body.subarray(21, 21 + idlen);
  const ct = body.subarray(21 + idlen);
  const ecdh = crypto.createECDH('prime256v1');
  ecdh.setPrivateKey(Buffer.from(jwk.d, 'base64url'));
  const uaPub = ecdh.getPublicKey();
  const secret = ecdh.computeSecret(asPub);
  const hk = (s, ikm, info, len) => Buffer.from(crypto.hkdfSync('sha256', ikm, s, info, len));
  const ikm = hk(Buffer.from(authB64, 'base64url'), secret, Buffer.concat([Buffer.from('WebPush: info\0'), uaPub, asPub]), 32);
  const cek = hk(salt, ikm, Buffer.from('Content-Encoding: aes128gcm\0'), 16);
  const nonce = hk(salt, ikm, Buffer.from('Content-Encoding: nonce\0'), 12);
  const d = crypto.createDecipheriv('aes-128-gcm', cek, nonce);
  d.setAuthTag(ct.subarray(ct.length - 16));
  const plain = Buffer.concat([d.update(ct.subarray(0, ct.length - 16)), d.final()]);
  let i = plain.length - 1;
  while (i >= 0 && plain[i] === 0) i--;
  if (plain[i] !== 2) throw new Error('no last-record delimiter');
  return plain.subarray(0, i).toString('utf8');
}
// VAPID: `vapid t=<jwt>, k=<key>`; the ES256 signature verifies with k, for the stub's origin.
function checkVapid(auth, key, origin) {
  const m = /^vapid t=([^,]+), k=(.+)$/.exec(auth || '');
  if (!m) throw new Error('no VAPID header: ' + auth);
  const [h, c, s] = m[1].split('.');
  const k = Buffer.from(m[2], 'base64url');
  const pub = crypto.createPublicKey({ key: { kty: 'EC', crv: 'P-256', x: k.subarray(1, 33).toString('base64url'), y: k.subarray(33).toString('base64url') }, format: 'jwk' });
  const ok = crypto.verify('sha256', Buffer.from(`${h}.${c}`), { key: pub, dsaEncoding: 'ieee-p1363' }, Buffer.from(s, 'base64url'));
  const claims = JSON.parse(Buffer.from(c, 'base64url'));
  return ok && m[2] === key && claims.aud === origin && claims.exp > Date.now() / 1000;
}

// ------------------------------------------------------------------ the server
let server = null;
function start() {
  return new Promise((resolve, reject) => {
    const p = spawn(BIN, ['web', '--listen', '127.0.0.1:0', '--root', ROOT], {
      stdio: ['ignore', 'pipe', 'inherit'], env: { ...process.env, HOME: process.env.WEB_HOME, PRISM_PUSH_LOOPBACK: '1' },
    });
    let out = '';
    const timer = setTimeout(() => reject(new Error('prism web did not start: ' + out)), 15000);
    p.stdout.on('data', (d) => {
      out += d;
      const m = out.match(/open http:\/\/127\.0\.0\.1:(\d+)\//);
      if (m) { clearTimeout(timer); server = p; resolve(Number(m[1])); }
    });
    p.on('exit', (c) => { clearTimeout(timer); if (!server) reject(new Error('prism web exited ' + c + ': ' + out)); });
  });
}

// The stand-in PushManager: a real key pair, an endpoint on the stub, kept across reloads.
function fakePush({ endpoint }) {
  const b64u = (buf) => btoa(String.fromCharCode(...new Uint8Array(buf))).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
  const unb = (s) => Uint8Array.from(atob(s.replace(/-/g, '+').replace(/_/g, '/')), (c) => c.charCodeAt(0));
  const make = (t) => t && {
    endpoint: t.endpoint, expirationTime: null, options: { userVisibleOnly: true, applicationServerKey: unb(t.appKey).buffer },
    toJSON() { return { endpoint: t.endpoint, expirationTime: null, keys: { p256dh: t.p256dh, auth: t.auth } }; },
    async unsubscribe() { localStorage.removeItem('test.push'); return true; },
  };
  PushManager.prototype.getSubscription = async function () { return make(JSON.parse(localStorage.getItem('test.push') || 'null')); };
  PushManager.prototype.subscribe = async function (opts) {
    const kp = await crypto.subtle.generateKey({ name: 'ECDH', namedCurve: 'P-256' }, true, ['deriveBits']);
    const t = {
      endpoint: `${endpoint}/push/${Math.random().toString(36).slice(2)}`,
      p256dh: b64u(await crypto.subtle.exportKey('raw', kp.publicKey)),
      auth: b64u(crypto.getRandomValues(new Uint8Array(16))),
      jwk: await crypto.subtle.exportKey('jwk', kp.privateKey),
      appKey: b64u(opts.applicationServerKey),
    };
    localStorage.setItem('test.push', JSON.stringify(t));
    return make(t);
  };
}

(async () => {
  await new Promise((r) => stub.listen(0, '127.0.0.1', r));
  const pushOrigin = `http://127.0.0.1:${stub.address().port}`;
  const port = await start();
  const url = `http://127.0.0.1:${port}/`;
  const origin = url.slice(0, -1);
  // The full Chromium (the headless shell reports notifications as denied whatever is granted).
  const browser = await chromium.launch({ channel: 'chromium' });
  const phone = { ...devices['iPhone 13'], colorScheme: 'light' };
  const openSettings = async (page) => {
    await page.locator('#nav-open').click();
    await page.locator('#nav .app-navtop', { hasText: 'Settings' }).click();
    const sec = page.locator('details.app-sec[data-sec=notify]');
    await sec.waitFor();
    return sec;
  };
  try {
    // 1. iPhone Safari in a tab: add to the Home Screen first.
    {
      const ctx = await browser.newContext(phone);
      const page = await ctx.newPage();
      page.on('pageerror', (e) => { console.error('page error', e); process.exitCode = 1; });
      await page.goto(url);
      const sec = await openSettings(page);
      await sec.locator('[data-push=ios]').waitFor();
      check((await sec.innerText()).includes('add Prism to the Home Screen first'), 'iPhone Safari in a tab gets the Home Screen hint');
      check(await sec.getByRole('button', { name: 'Turn on notifications' }).count() === 0, 'and no Turn on button');
      for (const k of ['Needs you', 'Finished', 'Failed']) check(await sec.getByRole('switch', { name: k }).isChecked(), `the ${k} switch is there and on`);
      await page.waitForTimeout(500);
      await shot(page, 'ios-not-on-home-screen', sec.locator('[data-push=ios]'));
      await ctx.close();
    }
    // 2. A plain-HTTP address (the By IP recipe on the phone): HTTPS is needed, said plainly.
    {
      const ctx = await browser.newContext(phone);
      await ctx.addInitScript(() => Object.defineProperty(window, 'isSecureContext', { value: false }));
      const page = await ctx.newPage();
      await page.goto(url);
      const sec = await openSettings(page);
      await sec.locator('[data-push=http]').waitFor();
      check((await sec.innerText()).includes('Notifications need the Tailscale (HTTPS) address.'), 'plain HTTP says notifications need the Tailscale (HTTPS) address');
      check(await sec.getByRole('button', { name: 'Use Over Tailscale' }).isVisible(), 'and offers the Over Tailscale recipe');
      check((await sec.locator('summary').innerText()).includes('Needs HTTPS'), 'the summary says Needs HTTPS');
      await page.waitForTimeout(500);
      await shot(page, 'plain-http-needs-https', sec.locator('[data-push=http]'));
      await ctx.close();
    }
    // 3. The Home Screen app.
    const ctx = await browser.newContext(phone);
    await ctx.grantPermissions(['notifications'], { origin });
    await ctx.addInitScript(() => Object.defineProperty(navigator, 'standalone', { value: true }));
    await ctx.addInitScript(fakePush, { endpoint: pushOrigin });
    const page = await ctx.newPage();
    page.on('pageerror', (e) => { console.error('page error', e); process.exitCode = 1; });
    await page.goto(url);
    await page.waitForFunction(() => navigator.serviceWorker.controller !== null || navigator.serviceWorker.getRegistration('/').then((r) => !!(r && r.active)));
    let sec = await openSettings(page);
    await sec.locator('[data-push=browser]', { hasText: 'Off for this browser' }).waitFor();
    check(await sec.getByRole('button', { name: 'Send test' }).isDisabled(), 'Send test waits for a browser');
    await shot(page, 'home-screen-app-off', sec);
    const sizes = await sec.locator('.app-sec-body button.ui-btn').evaluateAll((bs) => bs.filter((b) => b.offsetParent).map((b) => b.getBoundingClientRect().height));
    check(sizes.every((s) => s >= 43), `44 px touch targets (${sizes.join(',')})`);

    await sec.getByRole('button', { name: 'Turn on notifications' }).click();
    await sec.locator('[data-push=browser]', { hasText: 'On for this browser' }).waitFor();
    await sec.locator('[data-push-browser="iPhone · Safari"]', { hasText: '(this one)' }).waitFor();
    const sub = await page.evaluate(() => JSON.parse(localStorage.getItem('test.push')));
    check(sub && sub.endpoint.startsWith(pushOrigin), 'the page subscribed with the stub as its push service');
    await shot(page, 'notifications-on', sec);
    const key = sub.appKey;
    check(fs.existsSync(path.join(process.env.PRISM_STATE_DIR, 'prefs/push/vapid.json')), 'the VAPID key pair is in the user settings folder');
    check(!fs.existsSync(path.join(ROOT, 'notify/.prism/push')), 'and nothing of it in the project');

    // The service worker shows a decrypted message; a tap opens what it is about.
    const cdp = await ctx.newCDPSession(page);
    let regId = null;
    cdp.on('ServiceWorker.workerRegistrationUpdated', (e) => {
      for (const r of e.registrations) if (r.scopeURL === url && !r.isDeleted) regId = r.registrationId;
    });
    await cdp.send('ServiceWorker.enable');
    for (let i = 0; i < 50 && !regId; i++) await page.waitForTimeout(100);
    check(!!regId, 'the service worker is registered for the app');
    const deliver = async (text) => {
      await page.evaluate(async () => { for (const n of await (await navigator.serviceWorker.ready).getNotifications()) n.close(); });
      await cdp.send('ServiceWorker.deliverPushMessage', { origin, registrationId: regId, data: text });
      for (let i = 0; i < 100; i++) {
        const list = await page.evaluate(async () => (await (await navigator.serviceWorker.ready).getNotifications())
          .map((x) => ({ title: x.title, body: x.body, url: x.data && x.data.url, tag: x.tag })));
        if (list.length) return list;
        await page.waitForTimeout(100);
      }
      return [];
    };
    const tap = async () => {
      const sw = ctx.serviceWorkers()[0] || await ctx.waitForEvent('serviceworker');
      await sw.evaluate(async () => {
        const [x] = await self.registration.getNotifications();
        self.dispatchEvent(new NotificationEvent('notificationclick', { notification: x }));
      });
    };

    // Send test: encrypted for this browser, signed for the stub's origin.
    await sec.getByRole('button', { name: 'Send test' }).click();
    let p = await nextPost(15000);
    check(p.headers['content-encoding'] === 'aes128gcm' && p.headers.ttl === '86400', 'the push is aes128gcm with a TTL');
    check(checkVapid(p.headers.authorization, key, pushOrigin), 'the VAPID token verifies with the app key, for the push service origin');
    let msg = JSON.parse(decrypt(p.body, sub.jwk, sub.auth));
    check(msg.title === 'Prism' && msg.body === 'Notifications work on this browser.', `the test decrypts to its words (${JSON.stringify(msg)})`);
    await page.getByText('Sent to 1 browser.').waitFor();
    let shown = await deliver(JSON.stringify(msg));
    check(shown.length === 1 && shown[0].title === 'Prism' && shown[0].body === msg.body, `the service worker shows it (${JSON.stringify(shown)})`);
    await shot(page, 'send-test');

    // The switches are the user's own settings.
    await sec.getByRole('switch', { name: 'Finished' }).click();
    await page.getByText('Finished notifications are off.').waitFor();
    check(!(await sec.getByRole('switch', { name: 'Finished' }).isChecked()), 'Finished can be turned off');
    const prefs = fs.readFileSync(path.join(process.env.PRISM_STATE_DIR, 'prefs/prism.toml'), 'utf8');
    check(/\[notify\][^[]*finished = false/.test(prefs), 'it is saved as [notify] finished = false in the user settings');
    await sec.getByRole('switch', { name: 'Finished' }).click();
    await page.getByText('Finished notifications are on.').waitFor();
    await shot(page, 'switches', sec.getByRole('switch', { name: 'Needs you' }));

    // A run whose check keeps failing stops for the person: "needs you" on the phone.
    await page.locator('#nav-open').click();
    await page.locator('#nav .app-navproject', { hasText: /^notify$/ }).click();
    await page.locator('.ui-bottombar').getByRole('button', { name: 'Runs' }).click();
    await page.getByText('Nothing has run yet').waitFor();
    const k = Number(fs.existsSync(`${D}/oneshot`) ? fs.readFileSync(`${D}/oneshot`, 'utf8') : 0) + 1;
    for (const i of [k, k + 1]) fs.writeFileSync(`${D}/reply.${i}`, 'SIGNAL: changes_needed tried the obvious fix');
    const ask = page.getByRole('textbox', { name: 'What the run should do' });
    await ask.fill('make it work');
    await enter(ask);
    p = await nextPost(60000);
    msg = JSON.parse(decrypt(p.body, sub.jwk, sub.auth));
    check(msg.kind === 'needs_you' && msg.title === 'notify needs you', `a run that stopped says needs you (${msg.title})`);
    check(msg.body === 'The check failed twice. Choose what happens next.', `in plain words (${msg.body})`);
    check(msg.url === `/?open=runs&path=${encodeURI(path.join(ROOT, 'notify'))}`, `and opens that project's runs (${msg.url})`);
    check(p.headers.urgency === 'high', 'needs you is sent with high urgency');
    await page.getByRole('group', { name: 'A run needs you' }).waitFor({ timeout: 30000 });

    // Away from it (Home), the notification arrives; the tap opens the run that needs you.
    await page.locator('#nav-open').click();
    await page.locator('#nav .app-navtop', { hasText: 'Home' }).click();
    await page.locator('#view-home').waitFor();
    shown = await deliver(JSON.stringify(msg));
    check(shown[0].title === 'notify needs you' && shown[0].url === msg.url, 'the service worker shows the run notification');
    await tap();
    await page.getByRole('group', { name: 'A run needs you' }).waitFor({ timeout: 15000 });
    const where = await page.locator('#crumbs').innerText();
    check(where.includes('Runs') && where.includes('notify'), `the tap opened notify > Runs (${where.replace(/\n/g, ' / ')})`);
    check(await page.evaluate(async () => (await (await navigator.serviceWorker.ready).getNotifications()).length) === 0, 'the tapped notification is gone');
    await shot(page, 'tap-opened-the-run');
    await page.getByRole('group', { name: 'A run needs you' }).getByRole('button', { name: /Stop here/ }).click();
    await page.getByText('Left as it is. Nothing more runs.', { exact: false }).waitFor({ timeout: 30000 });

    // Off for this browser: it is no longer listed, and Send test has nobody to send to.
    sec = await openSettings(page);
    await sec.getByRole('button', { name: 'Turn off for this browser' }).click();
    await sec.locator('[data-push=browser]', { hasText: 'Off for this browser' }).waitFor();
    check(await sec.locator('[data-push-browser]').count() === 0, 'turned off, the browser is no longer listed');
    await shot(page, 'notifications-off', sec);
    check(posts.length === 0, 'nothing else was sent');
  } finally {
    await browser.close();
    if (server) server.kill('SIGTERM');
    stub.close();
  }
})().catch((e) => { console.error(e); process.exitCode = 1; if (server) server.kill('SIGTERM'); stub.close(); });
