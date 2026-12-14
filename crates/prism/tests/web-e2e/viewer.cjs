// The in-app viewer at phone size (see run.sh): an HTML file from Files opens over the whole window
// with the page's own styles, X (44 px, top right) and Escape close it; the sandboxed page cannot
// read the app's cookies or call its API; /open and a link in an answer open it too; an outside
// site that refuses framing gets the plain "Open in browser" message, one that allows it shows.
const { webkit, chromium, devices } = require('playwright');
const { spawn } = require('child_process');
const http = require('http');
const path = require('path');
const fs = require('fs');

const BIN = process.env.PRISM_BIN;
const ROOT = process.env.WEB_ROOT;
const SHOTS = process.env.VIEWER_SHOTS;
let server = null;

function start() {
  return new Promise((resolve, reject) => {
    const p = spawn(BIN, ['web', '--listen', '127.0.0.1:0', '--root', ROOT], { stdio: ['ignore', 'pipe', 'inherit'], env: { ...process.env, HOME: process.env.WEB_HOME, PRISM_TEST_PAGE_MS: '5' } });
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

// A text PDF of `pages` pages (page N says "Section N").
function textPdf(pages) {
  const objects = ['<< /Type /Catalog /Pages 2 0 R >>', '', '<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>'];
  const kids = [];
  for (let n = 1; n <= pages; n++) {
    const content = `BT /F1 12 Tf 72 720 Td (Page ${n} Section ${n} of the board) Tj ET`;
    objects.push(`<< /Length ${content.length} >>\nstream\n${content}\nendstream`);
    objects.push(`<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents ${objects.length} 0 R >>`);
    kids.push(`${objects.length} 0 R`);
  }
  objects[1] = `<< /Type /Pages /Kids [${kids.join(' ')}] /Count ${pages} >>`;
  let out = '%PDF-1.4\n';
  const offsets = objects.map((o, i) => { const at = out.length; out += `${i + 1} 0 obj\n${o}\nendobj\n`; return at; });
  const xref = out.length;
  out += `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n` + offsets.map((o) => `${String(o).padStart(10, '0')} 00000 n \n`).join('');
  out += `trailer\n<< /Size ${objects.length + 1} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`;
  return Buffer.from(out, 'latin1');
}

let n = 0;
async function shot(page, name) {
  n += 1;
  const file = path.join(SHOTS, `${String(n).padStart(2, '0')}-${name}.png`);
  await page.screenshot({ path: file });
  console.log('shot', file);
}
function check(cond, what) {
  if (!cond) throw new Error('failed: ' + what);
  console.log('ok', what);
}

// Another site: one page that refuses to be framed, one that allows it.
function outside() {
  const s = http.createServer((q, r) => {
    if (q.url === '/deny') { r.writeHead(200, { 'Content-Type': 'text/html', 'X-Frame-Options': 'DENY' }); r.end('<h1>no framing</h1>'); return; }
    if (q.url === '/csp') { r.writeHead(200, { 'Content-Type': 'text/html', 'Content-Security-Policy': "frame-ancestors 'none'" }); r.end('<h1>no framing</h1>'); return; }
    r.writeHead(200, { 'Content-Type': 'text/html' }); r.end('<title>Fine</title><h1 id="fine">framing is fine</h1>');
  });
  return new Promise((resolve) => s.listen(0, '127.0.0.1', () => resolve(s)));
}

(async () => {
  const demo = path.join(ROOT, 'demo');
  fs.mkdirSync(path.join(demo, 'docs'), { recursive: true });
  fs.writeFileSync(path.join(demo, 'docs', 'report.html'),
    '<!doctype html><title>Report</title><link rel="stylesheet" href="style.css"><h1 id="r">Quarterly report</h1><p>All green.</p>');
  fs.writeFileSync(path.join(demo, 'docs', 'style.css'), 'h1 { color: rgb(200, 0, 0); }');
  // A page that tries to reach the app: the API, the WebSocket, the cookies and its parent's page.
  fs.writeFileSync(path.join(demo, 'docs', 'probe.html'), `<!doctype html><title>Probe</title><h1>probe</h1><script>
    (async () => {
      const r = { origin: String(self.origin) };
      try { const x = await fetch('/api/projects'); r.api = 'read ' + x.status + ' ' + (await x.text()).slice(0, 20); } catch (e) { r.api = 'blocked'; }
      try { r.cookie = document.cookie; } catch (e) { r.cookie = 'blocked'; }
      try { r.parent = parent.document.title; } catch (e) { r.parent = 'blocked'; }
      r.ws = await new Promise((done) => {
        try {
          const w = new WebSocket('ws://' + location.host + '/ws');
          w.onopen = () => done('open'); w.onerror = () => done('refused'); w.onclose = () => done('refused');
        } catch (e) { done('refused'); }
        setTimeout(() => done('timeout'), 4000);
      });
      parent.postMessage({ probe: r }, '*');
    })();
  </script>`);
  const site = await outside();
  const sitePort = site.address().port;
  const kind = process.env.WEB_BROWSER === 'webkit' ? webkit : chromium;
  const browser = await kind.launch();
  const port = await start();
  const url = `http://127.0.0.1:${port}/`;
  try {
    const ctx = await browser.newContext({ ...devices['iPhone 13'], colorScheme: 'light' });
    const page = await ctx.newPage();
    page.on('pageerror', (e) => { console.error('page error', e); process.exitCode = 1; });
    await page.addInitScript(() => { window.probes = []; addEventListener('message', (e) => { if (e.data && e.data.probe) window.probes.push(e.data.probe); }); });
    await page.goto(url);
    await page.getByRole('button', { name: /^Open project demo/ }).waitFor();
    const menu = page.locator('#nav');
    await page.locator('#nav-open').click();
    await menu.locator('.app-navproject', { hasText: /^demo$/ }).click();
    const tab = async (t) => { await page.evaluate(() => document.activeElement && document.activeElement.blur()); await page.locator('.ui-bottombar').getByRole('button', { name: t }).click(); };

    // Files: an HTML file opens as the page, over the whole window.
    await tab('Files');
    await page.getByRole('button', { name: 'Folder docs' }).click();
    await page.getByRole('button', { name: 'File report.html' }).click();
    const view = page.getByRole('dialog', { name: 'Viewing report.html' });
    await view.waitFor();
    const frame = page.frameLocator('.app-web-frame');
    await frame.locator('#r').waitFor({ timeout: 10000 });
    check((await frame.locator('#r').innerText()) === 'Quarterly report', 'the HTML file shows as a page');
    let colour = '';
    for (let i = 0; i < 50 && colour !== 'rgb(200, 0, 0)'; i++) {
      colour = await frame.locator('#r').evaluate((e) => getComputedStyle(e).color);
      if (colour !== 'rgb(200, 0, 0)') await page.waitForTimeout(100);
    }
    check(colour === 'rgb(200, 0, 0)', `its own stylesheet loads beside it (${colour})`);
    const box = await view.boundingBox();
    const vp = page.viewportSize();
    check(box.x === 0 && box.y === 0 && box.width === vp.width && box.height === vp.height, `it takes over the whole window (${JSON.stringify(box)})`);
    const x = view.getByRole('button', { name: 'Close' });
    const xb = await x.boundingBox();
    check(xb.width >= 44 && xb.height >= 44, `the X is a 44 px target (${xb.width}x${xb.height})`);
    check(xb.x + xb.width >= vp.width - 8 && xb.y <= 8, `the X sits at the top right (${JSON.stringify(xb)})`);
    check(await view.getByRole('button', { name: 'Open in browser' }).isVisible(), 'the bar offers Open in browser');
    check((await view.locator('.app-web-sub').innerText()) === 'docs/report.html', 'the bar names the file');
    check(await page.locator('.app-web-frame').getAttribute('sandbox') === 'allow-scripts', 'a project file runs in a sandbox without same-origin rights');
    await shot(page, 'viewer-html-file');
    await x.click();
    await view.waitFor({ state: 'detached' });
    check(await page.getByRole('button', { name: 'File report.html' }).isVisible(), 'X closes it, back where it was');
    await shot(page, 'viewer-closed');
    // The tree is read again: a file made after it was shown appears with Refresh, and when the tab is opened again.
    fs.writeFileSync(path.join(demo, 'docs', 'later.html'), '<h1>later</h1>');
    await page.locator('.app-fbar').getByRole('button', { name: 'Refresh' }).click();
    await page.getByRole('button', { name: 'File later.html' }).waitFor({ timeout: 5000 });
    check(true, 'Refresh shows a file made after the tree was read');
    fs.writeFileSync(path.join(demo, 'docs', 'later2.html'), '<h1>later</h1>');
    await tab('Chat'); await tab('Files');
    await page.getByRole('button', { name: 'File later2.html' }).waitFor({ timeout: 5000 });
    check(true, 'opening Files again reads it afresh, the docs folder still open');
    const fbar = await page.locator('.app-fbar').boundingBox();
    check(fbar.height <= 64 && fbar.width <= page.viewportSize().width, `the search, Show ignored and Refresh fit one row (${Math.round(fbar.height)}px)`);
    // Source shows the text, as before.
    await page.getByRole('button', { name: 'File report.html' }).click();
    await view.waitFor();
    await view.getByRole('button', { name: 'Source' }).click();
    await page.locator('.app-viewer').getByText('Quarterly report').first().waitFor();
    check(true, 'Source shows the HTML as text');
    // Escape closes it on a computer.
    await page.locator('.app-vback').click();
    await page.getByRole('button', { name: 'File report.html' }).click();
    await view.waitFor();
    await page.keyboard.press('Escape');
    await view.waitFor({ state: 'detached' });
    check(true, 'Escape closes it');

    // The sandbox: the page cannot reach the API, the WebSocket, the cookies or the app's page.
    await page.getByRole('button', { name: 'File probe.html' }).click();
    await page.getByRole('dialog', { name: 'Viewing probe.html' }).waitFor();
    await page.waitForFunction(() => window.probes.length > 0, null, { timeout: 15000 });
    const pr = await page.evaluate(() => window.probes[0]);
    check(pr.origin === 'null', `the page has an origin of its own (${pr.origin})`);
    check(pr.api === 'blocked', `it cannot call /api (${pr.api})`);
    check(pr.ws !== 'open', `it cannot open the app's WebSocket (${pr.ws})`);
    check(pr.cookie === 'blocked' || pr.cookie === '', `it cannot read cookies (${pr.cookie})`);
    check(pr.parent === 'blocked', `it cannot reach the app's page (${pr.parent})`);
    await shot(page, 'viewer-sandbox');
    await page.getByRole('button', { name: 'Close' }).click();
    // Outside the project or in a hidden folder: nothing is served.
    const bad = await page.evaluate(async (p) => {
      const r = [];
      for (const f of ['../other/.prism/prism.toml', '.prism/prism.toml', '/etc/passwd']) {
        const x = await fetch(`/api/view?path=${encodeURIComponent(p)}&file=${encodeURIComponent(f)}`, { redirect: 'manual' });
        r.push(x.status);
      }
      return r;
    }, demo);
    check(bad.every((s) => s === 404), `files outside the project or hidden are refused (${bad})`);

    // /open from the chat, and a link in an answer.
    await tab('Chat');
    const msg = page.locator('#message');
    await msg.waitFor();
    await msg.fill('/open docs/report.html');
    await msg.press('Enter');
    await page.getByRole('dialog', { name: 'Viewing report.html' }).waitFor();
    await frame.locator('#r').waitFor({ timeout: 10000 });
    check(true, '/open docs/report.html opens it from the chat');
    await page.getByRole('button', { name: 'Close' }).click();
    await msg.fill('see [the report](docs/report.html)');
    await msg.press('Enter');
    const link = page.locator('.app-msg.assistant a', { hasText: 'the report' }).last();
    await link.waitFor({ timeout: 20000 });
    await link.click();
    await page.getByRole('dialog', { name: 'Viewing report.html' }).waitFor();
    check(true, 'a link to a project HTML file in an answer opens in the viewer');
    await page.getByRole('button', { name: 'Close' }).click();
    // An HTML attachment opens too.
    await page.locator('#file-input').setInputFiles({ name: 'card.html', mimeType: 'text/html', buffer: Buffer.from('<h1 id="c">attached card</h1>') });
    await page.waitForFunction(() => document.querySelector('#attached .app-chip[title="card.html"]') && !document.querySelector('#attached .up'));
    await msg.fill('look at this');
    await msg.press('Enter');
    const chip = page.locator('.app-msg.user').last().getByRole('button', { name: 'Open card.html' });
    await chip.waitFor({ timeout: 20000 });
    await chip.click();
    await page.getByRole('dialog', { name: 'Viewing card.html' }).waitFor();
    await frame.locator('#c').waitFor({ timeout: 10000 });
    check(true, 'an HTML attachment opens in the viewer');
    await shot(page, 'viewer-attachment');
    await page.getByRole('button', { name: 'Close' }).click();

    const docs = ['sheet.pdf', 'part.png', 'spec.docx'].map(name => path.resolve(__dirname, '../../../prism-core/tests/fixtures/attachments', name));
    await page.route('**/api/upload?*', route => route.abort(), { times: 1 });
    await page.locator('#file-input').setInputFiles(docs);
    await page.locator('#attached').getByRole('button', { name: 'Retry' }).click();
    await page.waitForFunction(() => document.querySelectorAll('#attached .app-chip').length === 3 && !document.querySelector('#attached .up, #attached .failed'));
    check(await page.locator('#attached .app-filesize').count() === 3, 'each attachment has a size');
    await page.evaluate(() => {
      const call = rpc.call.bind(rpc);
      rpc.call = (method, ...args) => {
        if (method !== 'session.send') return call(method, ...args);
        rpc.call = call;
        return Promise.reject(new Error('refused'));
      };
    });
    await msg.fill('compare documents');
    await msg.press('Enter');
    await page.waitForFunction(() => document.querySelector('#message').value === 'compare documents' && document.querySelectorAll('#attached .app-chip').length === 3);
    await msg.press('Enter');
    await page.locator('.app-msg.assistant').filter({ hasText: 'prism docs search' }).last().waitFor({ timeout: 20000 });
    await page.reload();
    const docsRow = page.locator('.app-msg.user').filter({ hasText: 'compare documents' }).last();
    await docsRow.getByRole('button', { name: 'Open sheet.pdf' }).click();
    await page.getByRole('dialog', { name: 'Viewing sheet.pdf' }).waitFor();
    check(await docsRow.locator('.app-chip').count() === 3, 'all documents survive retry and reload');
    await shot(page, 'viewer-pdf');
    await page.getByRole('button', { name: 'Close' }).click();

    // A long PDF converts in the background: the chip counts its pages (yellow), a message sent
    // meanwhile waits for it (the chip says so), Stop ends the conversion (red) and keeps the
    // message in the box; once a conversion ends, the waiting message goes by itself.
    // The count shows from the start ("page 1 of 1,500" as the upload is taken), never only
    // once the last pages are done.
    const uploaded = page.waitForResponse((r) => r.url().includes('/api/upload') && r.url().includes('name=manual.pdf'));
    await page.locator('#file-input').setInputFiles({ name: 'manual.pdf', mimeType: 'application/pdf', buffer: textPdf(1500) });
    const firstWords = (await (await uploaded).json()).words;
    check(firstWords === 'Converting… page 1 of 1,500', `the page count shows as soon as the upload is taken (${firstWords})`);
    const converting = page.locator('#attached .app-chip.up .app-chipstate', { hasText: /Converting… page \d/ });
    await converting.waitFor({ timeout: 20000 });
    const counted = Number((await converting.innerText()).match(/page ([\d,]+) of/)[1].replace(/,/g, ''));
    check(counted < 1500, `the chip counts before the last page (page ${counted})`);
    // Its yellow edge is a straight stripe inside the chip, not a border bent round its corner.
    const edge = await page.locator('#attached .app-chip.up').evaluate((el) => {
      const s = getComputedStyle(el), b = getComputedStyle(el, '::before');
      return { border: s.borderLeftWidth, stripe: b.width, top: b.top, color: b.backgroundColor };
    });
    check(edge.border === '1px' && edge.stripe === '3px' && edge.top !== '0px' && edge.color !== 'rgba(0, 0, 0, 0)', `the converting chip has a straight yellow edge (${JSON.stringify(edge)})`);
    await page.locator('#attached .app-chip.up').screenshot({ path: path.join(SHOTS, 'converting-chip-edge.png') });
    await msg.fill('summarise the manual');
    await msg.press('Enter');
    await page.locator('#attached .app-chipstate', { hasText: 'sends when done' }).waitFor({ timeout: 10000 });
    await shot(page, 'attachment-waiting');
    check(await msg.inputValue() === 'summarise the manual', 'a message waits in the box while its file converts');
    await page.getByRole('button', { name: 'Stop converting' }).click();
    await page.locator('#attached .app-chip.failed', { hasText: 'Conversion stopped.' }).waitFor({ timeout: 20000 });
    check(await msg.inputValue() === 'summarise the manual', 'Stop ends the conversion and keeps the message');
    await shot(page, 'attachment-stopped');
    await page.locator('#attached').getByRole('button', { name: 'Remove manual.pdf' }).click();
    await page.locator('#file-input').setInputFiles({ name: 'manual.pdf', mimeType: 'application/pdf', buffer: textPdf(400) });
    await converting.waitFor({ timeout: 20000 });
    await msg.press('Enter');
    await page.locator('.app-msg.assistant').filter({ hasText: '(400 pages)' }).last().waitFor({ timeout: 30000 });
    check(true, 'the waiting message went by itself once the conversion ended');

    // Enter while a file is still uploading queues the message like during a conversion: the
    // chip says it sends when done, and it goes by itself once the file is taken.
    await page.route('**/api/upload?*name=late.txt*', async (route) => { await new Promise((r) => setTimeout(r, 2500)); await route.continue(); });
    await page.locator('#file-input').setInputFiles({ name: 'late.txt', mimeType: 'text/plain', buffer: Buffer.from('late file\n') });
    await msg.fill('read the late file');
    await msg.press('Enter');
    await page.locator('#attached .app-chipstate', { hasText: /Uploading… · sends when done/ }).waitFor({ timeout: 2000 });
    check(!(await page.locator('.ui-toast', { hasText: 'Wait for the upload to finish' }).count()), 'Enter during an upload shows no wait-and-drop toast');
    await page.locator('.app-msg.user').filter({ hasText: 'read the late file' }).last().waitFor({ timeout: 20000 });
    check(true, 'the message sent during an upload went by itself once the file was ready');
    await page.unroute('**/api/upload?*name=late.txt*');

    // Outside sites: one that refuses framing gets the plain message; one that allows it shows.
    for (const p of ['deny', 'csp']) {
      await msg.fill(`/open http://localhost:${sitePort}/${p}`);
      await msg.press('Enter');
      const refused = page.locator('.app-web-refused');
      await refused.waitFor({ timeout: 15000 });
      check((await refused.innerText()).includes("doesn't let other apps show it") && await refused.getByRole('button', { name: 'Open in browser' }).isVisible(),
        `a site that refuses framing (${p}) gets a plain message and Open in browser`);
      if (p === 'deny') await shot(page, 'viewer-refused');
      await page.getByRole('button', { name: 'Close' }).click();
    }
    await msg.fill(`/open http://localhost:${sitePort}/fine`);
    await msg.press('Enter');
    await frame.locator('#fine').waitFor({ timeout: 10000 });
    await page.waitForTimeout(1500);
    check(await page.locator('.app-web-refused').count() === 0, 'a site that allows framing shows inside');
    check((await page.locator('.app-web-sub').innerText()) === `http://localhost:${sitePort}/fine`, 'the bar shows its address');
    await shot(page, 'viewer-outside-site');
    await page.getByRole('button', { name: 'Close' }).click();
    await msg.fill('/open javascript:alert(1)');
    await msg.press('Enter');
    await page.getByText('Only web pages (http or https) and files of this project can be opened.').waitFor();
    check(await page.locator('.app-web').count() === 0, 'anything else is refused with one sentence');
  } finally {
    if (server) server.kill('SIGTERM');
    site.close();
    await browser.close();
  }
})().catch((e) => { console.error(e); process.exit(1); });
