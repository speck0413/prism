// Settings > Document models (see run.sh): with no models anywhere, every role shows Missing and
// nothing is downloaded until a button is pressed. Against fake servers (never the real Hugging
// Face): an offline source says "offline"; a default whose bytes do not match its pin is refused
// and deleted; a custom Hugging Face model downloads with visible progress and is used as given
// (no checksum); a custom file is used as given; "Use the default" takes the choice back. The
// requests carry a generic user agent and nothing else about the person.
const { chromium, devices } = require('playwright');
const { spawn } = require('child_process');
const http = require('http');
const net = require('net');
const path = require('path');
const fs = require('fs');

const BIN = process.env.PRISM_BIN;
const ROOT = process.env.DM_ROOT;
const SHOTS = process.env.DM_SHOTS;
const WORK = process.env.DM_WORK;
const PREFS = path.join(process.env.PRISM_STATE_DIR, 'prefs');
const USER = path.join(PREFS, 'prism.toml');
const CACHE = path.join(WORK, 'models-cache');
let server = null;
let n = 0;

function start(env) {
  return new Promise((resolve, reject) => {
    const p = spawn(BIN, ['web', '--listen', '127.0.0.1:0', '--root', ROOT], { stdio: ['ignore', 'pipe', 'inherit'], env: { ...process.env, HOME: process.env.WEB_HOME, ...env } });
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
// A fake Hugging Face: /<repo>/resolve/<rev>/<file> redirects to a "CDN" path, like the real one.
// The pinned table model is served with the wrong bytes; a custom model slowly, so the progress
// shows. Every request's headers are kept.
function fakeHub() {
  const seen = [];
  const s = http.createServer((req, res) => {
    seen.push({ url: req.url, headers: req.headers, raw: req.rawHeaders });
    const m = req.url.match(/^\/([^/]+\/[^/]+)\/resolve\/([^/]+)\/(.+)$/);
    if (m) { res.statusCode = 302; res.setHeader('location', `/cdn/${m[1]}/${m[3]}`); return res.end(); }
    if (req.url.startsWith('/cdn/docling-project/docling-models/')) { res.setHeader('content-length', 1000); return res.end(Buffer.alloc(1000, 7)); }
    if (req.url === '/cdn/me/my-layout/model.safetensors') {
      const size = 4 * 1024 * 1024; const step = 256 * 1024;
      res.setHeader('content-length', size);
      let sent = 0;
      const t = setInterval(() => { res.write(Buffer.alloc(step, 1)); sent += step; if (sent >= size) { clearInterval(t); res.end(); } }, 200);
      return;
    }
    res.statusCode = 404; res.end();
  });
  return new Promise((r) => s.listen(0, '127.0.0.1', () => r({ s, port: s.address().port, seen })));
}
// A port nothing listens on: the "offline" source.
function closedPort() {
  return new Promise((r) => { const s = net.createServer(); s.listen(0, '127.0.0.1', () => { const p = s.address().port; s.close(() => r(p)); }); });
}
async function shot(page, name) {
  n += 1;
  const file = path.join(SHOTS, `${String(n).padStart(2, '0')}-${name}.png`);
  await page.screenshot({ path: file, fullPage: true });
  console.log('shot', file);
}
function check(cond, what) {
  if (!cond) throw new Error('failed: ' + what);
  console.log('ok', what);
}

(async () => {
  fs.mkdirSync(PREFS, { recursive: true });
  fs.writeFileSync(USER, '# my own notes\n[ui]\nshow_models = true\n');
  const hub = await fakeHub();
  const offline = await closedPort();
  const port = await start({ HF_ENDPOINT: `http://127.0.0.1:${hub.port}`, PRISM_MODELSCOPE_ENDPOINT: `http://127.0.0.1:${offline}`, PRISM_MODELS_CACHE: CACHE });
  const browser = await chromium.launch();
  try {
    const ctx = await browser.newContext({ ...devices['iPhone 13'], viewport: { width: 390, height: 844 }, colorScheme: 'light' });
    const page = await ctx.newPage();
    page.on('pageerror', (e) => { console.error('page error', e); process.exitCode = 1; });
    await page.goto(`http://127.0.0.1:${port}/`);
    const menu = page.locator('#nav');
    if (await menu.isHidden()) await page.locator('#nav-open').click();
    await menu.locator('.app-navtop', { hasText: 'Settings' }).click();
    const sec = page.locator('details[data-sec=docmodels]');
    await sec.locator('[data-docmodel=layout]').waitFor();
    const row = (role) => sec.locator(`[data-docmodel=${role}]`);
    check(await sec.evaluate((d) => d.open), 'with models missing the section starts open');
    check((await sec.locator('summary').innerText()).includes('4 missing'), 'the summary counts the missing models');
    for (const r of ['ocr_detection', 'ocr_recognition', 'layout', 'table']) {
      check(await row(r).getAttribute('data-status') === 'error' && (await row(r).innerText()).includes('Missing'), `${r} shows Missing in red`);
    }
    check((await row('layout').innerText()).includes('docling-project/docling-layout-heron (Hugging Face)'), 'the default names its Hugging Face model');
    check((await row('ocr_detection').innerText()).includes('RapidAI/RapidOCR (ModelScope)'), 'the OCR default names its real source');
    check((await sec.locator('[data-docm=download-all]').innerText()).includes('348 MB'), 'Download all says how much it fetches');
    check(hub.seen.length === 0, 'nothing was downloaded before a button was pressed');
    await shot(page, 'missing');

    // Offline: the ModelScope source cannot be reached.
    await row('ocr_detection').locator('[data-docm=download]').click();
    await sec.locator('[data-docm=failed]').waitFor({ timeout: 20000 });
    const off = await sec.locator('[data-docm=failed]').innerText();
    check(/offline/.test(off) && /offline installer/.test(off), `offline says so plainly (${off})`);
    await shot(page, 'offline');

    // A default whose bytes are not the pinned ones is refused and deleted.
    await row('table').locator('[data-docm=download]').click();
    await page.waitForFunction(() => /did not match its checksum/.test(document.querySelector('[data-docm=failed]')?.innerText || ''), null, { timeout: 20000 });
    check(!fs.existsSync(path.join(CACHE, 'tableformer/fast/tableformer_fast.safetensors')), 'the bad download is not kept');
    check(!fs.readdirSync(path.join(CACHE, 'tableformer/fast')).length, 'nor its part file');
    const first = hub.seen[0];
    check(first.url === '/docling-project/docling-models/resolve/2199320848bb9a8a519d22e4b528185a4f9a6f64/model_artifacts/tableformer/fast/tableformer_fast.safetensors', 'the default is fetched at its pinned revision');
    const names = first.raw.filter((_, i) => i % 2 === 0).map((k) => k.toLowerCase());
    check(names.join(',') === 'host,user-agent,accept,accept-encoding,connection' && first.headers['user-agent'] === 'prism', `only a generic user agent goes out (${names.join(',')})`);

    // A custom Hugging Face model: saved, downloaded with progress, used as given.
    await row('layout').locator('[data-docm=custom]').click();
    await row('layout').locator('input').fill('hf:me/my-layout/model.safetensors');
    await row('layout').getByRole('button', { name: 'Save' }).click();
    await page.waitForFunction(() => /not downloaded yet/.test(document.querySelector('[data-docmodel=layout]')?.innerText || ''));
    check(fs.readFileSync(USER, 'utf8').includes('[documents]\nlayout = "hf:me/my-layout/model.safetensors"'), 'the choice is in the user settings file');
    check(fs.readFileSync(USER, 'utf8').includes('# my own notes'), 'the rest of the file is kept');
    await row('layout').locator('[data-docm=download]').click();
    await sec.locator('[data-docm=progress]').waitFor({ timeout: 10000 });
    await page.waitForFunction(() => /Downloading Page layout: \d+ MB/.test(document.querySelector('[data-docm=progress]')?.innerText || ''));
    check(await sec.locator('[data-docm=progress]').getAttribute('data-status') === 'running', 'a running download is yellow');
    await shot(page, 'downloading');
    await page.waitForFunction(() => /Your model/.test(document.querySelector('[data-docmodel=layout]')?.innerText || ''), null, { timeout: 20000 });
    const lay = await row('layout').innerText();
    check(/no checksum/.test(lay) && /Custom: hf:me\/my-layout\/model.safetensors/.test(lay), 'a custom model says it is used as given');
    check(await row('layout').getAttribute('data-status') === 'ok', 'and shows present');
    check(fs.statSync(path.join(CACHE, 'custom/me/my-layout/main/model.safetensors')).size === 4 * 1024 * 1024, 'it is in the model cache');

    // A custom file on that computer.
    const mine = path.join(WORK, 'my-table.safetensors');
    fs.writeFileSync(mine, 'mine');
    await row('table').locator('[data-docm=custom]').click();
    await row('table').locator('input').fill(mine);
    await row('table').locator('input').press('Enter');
    await page.waitForFunction(() => /Your model/.test(document.querySelector('[data-docmodel=table]')?.innerText || ''));
    check(!(await row('table').locator('[data-docm=download]').count()), 'a custom file has nothing to download');
    await shot(page, 'custom');
    await page.setViewportSize({ width: 1280, height: 900 });
    await shot(page, 'custom-1280');

    // Back to the default.
    await row('table').locator('[data-docm=default]').click();
    await page.waitForFunction(() => /Missing/.test(document.querySelector('[data-docmodel=table]')?.innerText || ''));
    check(!fs.readFileSync(USER, 'utf8').includes('table ='), 'the choice is gone from the settings file');
    console.log('document models e2e passed');
  } finally {
    await browser.close();
    if (server) server.kill();
    hub.s.close();
  }
})().catch((e) => { console.error(e); process.exit(1); });
