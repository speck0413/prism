// The in-app viewer at phone size (see run.sh): an HTML file from Files opens over the whole window
// with the page's own styles, X (44 px, top right) and Escape close it; the sandboxed page cannot
// read the app's cookies or call its API; /open and a link in an answer open it too; an outside
// site that refuses framing gets the plain "Open in browser" message, one that allows it shows.
const { webkit, chromium, devices } = require('playwright');
const { enter } = require('./enter.cjs');
const { textPdf, pptx, png, wav, csv } = require('./fixtures.cjs');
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

let n = 0;
async function shot(page, name) {
  n += 1;
  const file = path.join(SHOTS, `${String(n).padStart(2, '0')}-${name}.png`);
  await page.screenshot({ path: file });
  console.log('shot', file);
}
const fileUrlOf = (proj, rel) => `/api/file?path=${encodeURIComponent(proj)}&file=${encodeURIComponent(rel)}`;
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
    await enter(msg);
    await page.getByRole('dialog', { name: 'Viewing report.html' }).waitFor();
    await frame.locator('#r').waitFor({ timeout: 10000 });
    check(true, '/open docs/report.html opens it from the chat');
    await page.getByRole('button', { name: 'Close' }).click();
    await msg.fill('see [the report](docs/report.html)');
    await enter(msg);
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
    await enter(msg);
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
    await enter(msg);
    await page.waitForFunction(() => document.querySelector('#message').value === 'compare documents' && document.querySelectorAll('#attached .app-chip').length === 3);
    await enter(msg);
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
    await enter(msg);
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
    await enter(msg);
    await page.locator('.app-msg.assistant').filter({ hasText: '(400 pages)' }).last().waitFor({ timeout: 30000 });
    check(true, 'the waiting message went by itself once the conversion ended');

    // Enter while a file is still uploading queues the message like during a conversion: the
    // chip says it sends when done, and it goes by itself once the file is taken.
    await page.route('**/api/upload?*name=late.txt*', async (route) => { await new Promise((r) => setTimeout(r, 2500)); await route.continue(); });
    await page.locator('#file-input').setInputFiles({ name: 'late.txt', mimeType: 'text/plain', buffer: Buffer.from('late file\n') });
    await msg.fill('read the late file');
    await enter(msg);
    await page.locator('#attached .app-chipstate', { hasText: /Uploading… · sends when done/ }).waitFor({ timeout: 2000 });
    check(!(await page.locator('.ui-toast', { hasText: 'Wait for the upload to finish' }).count()), 'Enter during an upload shows no wait-and-drop toast');
    await page.locator('.app-msg.user').filter({ hasText: 'read the late file' }).last().waitFor({ timeout: 20000 });
    check(true, 'the message sent during an upload went by itself once the file was ready');
    await page.unroute('**/api/upload?*name=late.txt*');

    // A file the agent links in chat opens as a preview, with Save; by type.
    const docsDir = path.join(demo, 'docs');
    fs.writeFileSync(path.join(docsDir, 'notes.md'), '# Notes heading\n\nSome **bold** words and a [sibling](report.html).\n');
    fs.writeFileSync(path.join(docsDir, 'pic.png'), png());
    fs.writeFileSync(path.join(docsDir, 'two pages.pdf'), textPdf(2));
    fs.writeFileSync(path.join(docsDir, 'parts.csv'), csv());
    fs.writeFileSync(path.join(docsDir, 'deck.pptx'), pptx('Roadmap milestone'));
    fs.writeFileSync(path.join(docsDir, 'blob.bin'), Buffer.from([0, 1, 2, 3, 4]));
    fs.writeFileSync(path.join(docsDir, 'beep.wav'), wav());
    fs.writeFileSync(path.join(docsDir, 'main.rs'), 'fn main() { println!("hi"); }\n');
    fs.writeFileSync(path.join(demo, '..', 'secret.md'), 'outside the project');
    await msg.fill('here: [the notes](docs/notes.md) [the picture](./docs/pic.png) [the pdf](docs/two%20pages.pdf) [parts](docs/parts.csv) [the deck](docs/deck.pptx) [blob](docs/blob.bin) [beep](docs/beep.wav) [code](docs/main.rs) [gone](docs/gone.pdf) [out](../secret.md) [up](docs/../docs/notes.md) [anchor](#top)');
    await enter(msg);
    const said = page.locator('.app-msg.assistant').filter({ hasText: 'the notes' }).last();
    await said.waitFor({ timeout: 20000 });
    const tap = (label) => said.locator('a', { hasText: new RegExp(`^${label}$`) });
    check(await tap('the notes').getAttribute('data-view') === 'docs/notes.md', 'a project path in an answer is a tappable link');
    check(await tap('the picture').getAttribute('data-view') === 'docs/pic.png', 'a ./ path is tidied');
    check(await tap('up').getAttribute('data-view') === 'docs/notes.md', 'a path with .. that stays inside is tidied');
    check(await said.locator('a', { hasText: /^out$/ }).count() === 0 && await said.locator('a', { hasText: /^anchor$/ }).count() === 0, 'a path that leaves the project and an #anchor are not links');
    const dlg = (name) => page.getByRole('dialog', { name: `Viewing ${name}` });
    const saveOf = (name) => dlg(name).getByRole('link', { name: `Save ${name}` });
    const closeIt = async () => { await page.getByRole('button', { name: 'Close' }).click(); await page.locator('.app-web').waitFor({ state: 'detached' }); };
    const saveWorks = async (name, rel) => {
      const href = await saveOf(name).getAttribute('href');
      check(href.includes('/api/file?') && href.includes('download=1') && href.includes(encodeURIComponent(rel)), `Save for ${name} points at the download (${href})`);
      check(await saveOf(name).getAttribute('download') === name, `Save for ${name} names the file`);
      const got = await page.evaluate(async (u) => { const r = await fetch(u); return { s: r.status, d: r.headers.get('content-disposition') }; }, href);
      check(got.s === 200 && /^attachment; filename="/.test(got.d) && got.d.includes("filename*=UTF-8''"), `the download for ${name} is an attachment (${got.d})`);
    };

    await tap('the notes').click();
    await dlg('notes.md').locator('.app-fv-md h1, .app-fv-md .md-h', { hasText: 'Notes heading' }).first().waitFor({ timeout: 10000 });
    check((await dlg('notes.md').locator('.app-fv-md strong').innerText()) === 'bold', 'Markdown is rendered');
    await saveWorks('notes.md', 'docs/notes.md');
    await shot(page, 'file-markdown');
    // A link inside the Markdown opens the next file.
    await dlg('notes.md').locator('.app-fv-md a', { hasText: 'sibling' }).click();
    await dlg('report.html').waitFor();
    await closeIt();

    await tap('the picture').click();
    await page.waitForFunction(() => { const i = document.querySelector('.app-fv-img'); return i && i.complete && i.naturalWidth === 1; }, null, { timeout: 10000 });
    check(true, 'a picture shows');
    await saveWorks('pic.png', 'docs/pic.png');
    await closeIt();

    await tap('the pdf').click();
    await page.waitForFunction(() => document.querySelectorAll('.app-pdf-page[data-state="drawn"]').length === 2, null, { timeout: 30000 });
    const pdfInfo = await page.evaluate(() => [...document.querySelectorAll('.app-pdf-page canvas')].map((c) => {
      const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data; let dark = 0;
      for (let i = 0; i < d.length; i += 4) if (d[i] < 100 && d[i + 3] > 0) dark++;
      return { w: c.width, dark };
    }));
    check(pdfInfo.length === 2 && pdfInfo.every((c) => c.w > 200 && c.dark > 20), `every page of the PDF is drawn (${JSON.stringify(pdfInfo)})`);
    check(await page.locator('.app-pdf-page').count() === 2 && await page.locator('.app-pdf').getAttribute('aria-label') === '2 pages', 'both pages are in the scroll');
    await saveWorks('two pages.pdf', 'docs/two pages.pdf');
    await shot(page, 'file-pdf');
    await closeIt();

    await tap('parts').click();
    await dlg('parts.csv').locator('.app-fv-table').waitFor();
    check((await dlg('parts.csv').locator('th').allInnerTexts()).join('|') === 'Part|Stock', 'a CSV is a table with its first row as the header');
    check((await dlg('parts.csv').locator('tbody tr').count()) === 2 && (await dlg('parts.csv').locator('tbody td').nth(2).innerText()) === 'Cap, big', 'its rows follow, quoted commas kept');
    await saveWorks('parts.csv', 'docs/parts.csv');
    await closeIt();

    await tap('the deck').click();
    await dlg('deck.pptx').locator('.app-fv-md', { hasText: 'Roadmap milestone' }).waitFor({ timeout: 20000 });
    check((await dlg('deck.pptx').locator('.app-fv-note').innerText()) === 'Preview shows the text; Save gives the real file.', 'a PowerPoint file previews as text, and says so');
    check(fs.existsSync(path.join(demo, '.prism/converted/docs/deck.pptx.md')), 'the conversion is kept under .prism');
    await saveWorks('deck.pptx', 'docs/deck.pptx');
    await shot(page, 'file-pptx');
    await closeIt();

    await tap('blob').click();
    await dlg('blob.bin').locator('.app-fv-other').waitFor();
    const other = await dlg('blob.bin').locator('.app-fv-other').innerText();
    check(other.includes('blob.bin') && other.includes('5 B') && await dlg('blob.bin').getByRole('link', { name: 'Save' }).count() >= 1, `an unknown type shows its name, size and Save (${other.replace(/\n/g, ' | ')})`);
    await closeIt();

    await tap('beep').click();
    await dlg('beep.wav').locator('audio.app-fv-audio').waitFor();
    const ranged = await page.evaluate(async (u) => { const r = await fetch(u, { headers: { Range: 'bytes=0-9' } }); return [r.status, (await r.arrayBuffer()).byteLength]; }, fileUrlOf(demo, 'docs/beep.wav'));
    check(ranged[0] === 206 && ranged[1] === 10, `sound and video get byte ranges (${ranged})`);
    await closeIt();

    await tap('code').click();
    await dlg('main.rs').locator('.app-code', { hasText: 'println' }).waitFor();
    check(true, 'code shows as text');
    await closeIt();

    await tap('gone').click();
    await dlg('gone.pdf').locator('.app-web-refused').waitFor();
    check((await dlg('gone.pdf').locator('.app-web-refused').innerText()) === "That file isn't in the project.", 'a missing file says so plainly');
    check(await dlg('gone.pdf').getByRole('link', { name: /^Save/ }).count() === 0, 'and offers no Save');
    await closeIt();

    // From the Files tab the same viewer opens, Save there too.
    await tab('Files');
    if (!(await page.getByRole('button', { name: 'File notes.md' }).isVisible())) await page.getByRole('button', { name: 'Folder docs' }).click();
    await page.getByRole('button', { name: 'File notes.md' }).click();
    await dlg('notes.md').locator('.app-fv-md').waitFor();
    check(await saveOf('notes.md').count() === 1, 'a file opened from Files has Save');
    await closeIt();
    await tab('Chat');

    // A chat project keeps what is attached in a visible files/ folder, the same for every chat.
    const chatty = path.join(ROOT, 'chatty');
    fs.mkdirSync(chatty, { recursive: true });
    require('child_process').execFileSync(BIN, ['init'], { cwd: chatty, stdio: 'ignore', env: process.env });
    fs.appendFileSync(path.join(chatty, '.prism', 'prism.toml'), '\n[project]\nkind = "chat"\n');
    try {
      await page.reload();
      await page.locator('#nav-open').click();
      await page.locator('#nav .app-navproject', { hasText: /^chatty$/ }).click();
      const cmsg = page.locator('#message');
      await cmsg.waitFor();
      const sheet = path.resolve(__dirname, '../../../prism-core/tests/fixtures/attachments/sheet.pdf');
      for (const [i, word] of ['first', 'second'].entries()) {
        await page.locator('#file-input').setInputFiles(sheet);
        await page.waitForFunction(() => document.querySelector('#attached .app-chip') && !document.querySelector('#attached .up'), null, { timeout: 30000 });
        await cmsg.fill(`${word} look`);
        await enter(cmsg);
        await page.locator('.app-msg.user').filter({ hasText: `${word} look` }).last().waitFor({ timeout: 30000 });
        await page.locator('.app-msg.assistant').filter({ hasText: `echo ${word} look` }).last().waitFor({ timeout: 30000 }).catch(() => {});
      }
      const names = fs.readdirSync(path.join(chatty, 'files')).sort();
      check(JSON.stringify(names) === JSON.stringify(['sheet (2).pdf', 'sheet.pdf']), `attachments land in files/ with a number on a clash (${names})`);
      check(!fs.existsSync(path.join(chatty, '.prism', 'chats')) || !fs.readdirSync(path.join(chatty, '.prism', 'chats')).some((c) => fs.existsSync(path.join(chatty, '.prism', 'chats', c, 'uploads'))), 'nothing is kept in the chat\'s hidden uploads');
      await tab('Files');
      await page.getByRole('button', { name: 'Folder files' }).click();
      await page.getByRole('button', { name: 'File sheet.pdf' }).waitFor({ timeout: 10000 });
      await page.getByRole('button', { name: 'File sheet (2).pdf' }).waitFor();
      check(true, 'the Files tab shows them under files/');
      check(await page.getByRole('button', { name: /^File .*\.md$/ }).count() === 0, 'no converted copy clutters files/');
      await page.getByRole('button', { name: 'File sheet.pdf' }).click();
      await page.waitForFunction(() => document.querySelectorAll('.app-pdf-page[data-state="drawn"]').length >= 1, null, { timeout: 30000 });
      check(await saveOf('sheet.pdf').count() === 1, 'a file of files/ opens with Save');
      await shot(page, 'chat-project-files');
      await closeIt();
    } finally {
      fs.rmSync(chatty, { recursive: true, force: true });
    }
    await page.reload();
    await page.locator('#nav-open').waitFor();
    await page.locator('#nav-open').click();
    await menu.locator('.app-navproject', { hasText: /^demo$/ }).click();
    await page.locator('#message').waitFor();

    // Outside sites: one that refuses framing gets the plain message; one that allows it shows.
    for (const p of ['deny', 'csp']) {
      await msg.fill(`/open http://localhost:${sitePort}/${p}`);
      await enter(msg);
      const refused = page.locator('.app-web-refused');
      await refused.waitFor({ timeout: 15000 });
      check((await refused.innerText()).includes("doesn't let other apps show it") && await refused.getByRole('button', { name: 'Open in browser' }).isVisible(),
        `a site that refuses framing (${p}) gets a plain message and Open in browser`);
      if (p === 'deny') await shot(page, 'viewer-refused');
      await page.getByRole('button', { name: 'Close' }).click();
    }
    await msg.fill(`/open http://localhost:${sitePort}/fine`);
    await enter(msg);
    await frame.locator('#fine').waitFor({ timeout: 10000 });
    await page.waitForTimeout(1500);
    check(await page.locator('.app-web-refused').count() === 0, 'a site that allows framing shows inside');
    check((await page.locator('.app-web-sub').innerText()) === `http://localhost:${sitePort}/fine`, 'the bar shows its address');
    await shot(page, 'viewer-outside-site');
    await page.getByRole('button', { name: 'Close' }).click();
    await msg.fill('/open javascript:alert(1)');
    await enter(msg);
    await page.getByText('Only web pages (http or https) and files of this project can be opened.').waitFor();
    check(await page.locator('.app-web').count() === 0, 'anything else is refused with one sentence');
  } finally {
    if (server) server.kill('SIGTERM');
    site.close();
    await browser.close();
  }
})().catch((e) => { console.error(e); process.exit(1); });
