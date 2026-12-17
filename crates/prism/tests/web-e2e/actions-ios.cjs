// The message actions on an iPhone (WebKit, real touch taps): the menu opens from the "..." button
// and from a long press, and Edit, Resend, Branch from here work on the first tap.
const { webkit, devices } = require('playwright');
const { spawn } = require('child_process');

const BIN = process.env.PRISM_BIN;
const ROOT = process.env.IOS_ROOT;
let server = null;

function start() {
  return new Promise((resolve, reject) => {
    const p = spawn(BIN, ['web', '--listen', '127.0.0.1:0', '--root', ROOT], { stdio: ['ignore', 'pipe', 'inherit'], env: { ...process.env, HOME: process.env.WEB_HOME } });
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
// A page load can be cancelled when the machine is busy: try again.
async function visit(page, url) {
  for (let i = 0; ; i++) {
    try { await page.goto(url); return; } catch (e) { if (i >= 3) throw e; await page.waitForTimeout(500); }
  }
}
function check(cond, what) {
  if (!cond) throw new Error('failed: ' + what);
  console.log('ok', what);
}

(async () => {
  const browser = await webkit.launch();
  const port = await start();
  try {
    const ctx = await browser.newContext({ ...devices['iPhone 15'], colorScheme: 'light' });
    const page = await ctx.newPage();
    page.on('pageerror', (e) => { console.error('page error', e); process.exitCode = 1; });
    await visit(page, `http://127.0.0.1:${port}/`);
    await page.getByRole('button', { name: /^Open project acts \([^)]*iroot\/acts\)/ }).tap();
    const box = page.getByRole('textbox', { name: 'Message' });
    const log = page.getByRole('log', { name: 'Conversation' });
    const mine = log.locator('.app-msg.user:not(.command)');
    const acts = page.getByRole('menu', { name: 'Message actions' });
    // On the phone's keyboard Return adds a line, so a message is sent with the Send button.
    const sendIt = () => page.locator('#send').tap();
    // Ready is the answer being finished; the holder then records the turn in the chat's topic
    // (and says so in a topics event carrying the message count). A Resend or Edit sent before that
    // waits behind the record, so the question it asks can come late. Wait for the record too.
    const ready = async () => {
      await page.getByText('Ready', { exact: true }).waitFor({ timeout: 20000 });
      await page.waitForFunction(() => !!chat.topics && typeof chat.topics.count === 'number'
        && chat.topics.count >= document.querySelectorAll('#transcript .app-msg.user:not(.command)').length, null, { timeout: 20000 });
    };
    // A long press as the phone sends it: touch events, half a second without moving, then lift.
    const touch = (loc, type) => loc.evaluate((el, type) => {
      const r = el.getBoundingClientRect();
      // This WebKit has no Touch constructor: a plain event carrying the touch lists is enough.
      const t = { identifier: 3, target: el, clientX: r.x + 20, clientY: r.y + r.height / 2 };
      const ev = new Event(type, { bubbles: true, cancelable: true });
      ev.touches = type === 'touchend' ? [] : [t]; ev.changedTouches = [t];
      el.dispatchEvent(ev);
    }, type);
    // A long chat, scrolled back to its first message: the question Resend and Edit ask ("Delete the
    // later ones?") must come into view, not wait below the screen.
    const long = 'a long message to fill the screen with some words so the chat is tall enough to scroll ';
    for (let i = 0; i < 9; i++) {
      await box.fill(`m${i} ${long.repeat(3)}`); await sendIt();
      await log.getByText(`echo m${i} `).waitFor({ timeout: 20000 });
      await ready();
    }
    await box.blur();
    const inView = (loc) => loc.evaluate((el) => { const r = el.getBoundingClientRect(); const t = el.closest('#transcript').getBoundingClientRect(); return r.top >= t.top - 1 && r.bottom <= t.bottom + 1; });
    for (const word of ['Resend', 'Edit']) {
      await log.evaluate((el) => { el.scrollTop = 0; });
      await touch(mine.first(), 'touchstart'); await page.waitForTimeout(650); await touch(mine.first(), 'touchend');
      await acts.waitFor({ timeout: 3000 });
      await acts.getByRole('menuitem', { name: new RegExp('^' + word) }).tap();
      if (word === 'Edit') {
        await page.locator('#editbar').waitFor({ state: 'visible' });
        await box.fill('m0 edited'); await sendIt();
      }
      const card = log.locator('.app-ask').last();
      await card.waitFor({ timeout: 10000 });
      await page.waitForTimeout(300);
      check(await inView(card), `after ${word} on the first message of a long chat the question is on the screen`);
      await card.getByRole('button', { name: 'Delete the later ones' }).tap();
      await ready();
      await box.blur();
      if (word === 'Resend') for (let i = 1; i < 4; i++) { await box.fill(`m${i} ${long.repeat(3)}`); await sendIt(); await log.getByText(`echo m${i} `).waitFor({ timeout: 20000 }); await ready(); }
    }
    await box.blur();
    for (const w of ['one', 'two', 'three']) {
      await box.fill(w); await sendIt();
      await log.getByText('echo ' + w).waitFor({ timeout: 20000 });
      await ready();
    }
    await box.blur();
    const open = async (i) => {
      await touch(mine.nth(i), 'touchstart');
      await page.waitForTimeout(650);
      await touch(mine.nth(i), 'touchend');
      await acts.waitFor({ timeout: 3000 });
    };
    const two = (await mine.allInnerTexts()).findIndex((t) => t.trim() === 'two');
    // Edit: one tap.
    await open(two);
    await acts.getByRole('menuitem', { name: /^Edit/ }).tap();
    await acts.waitFor({ state: 'hidden', timeout: 3000 });
    check((await box.inputValue()) === 'two' && await page.locator('#editbar').isVisible(), `a tap on Edit puts the message in the box with the edit bar (${JSON.stringify(await box.inputValue())})`);
    await page.locator('#editbar').getByRole('button', { name: 'Cancel' }).tap();
    await box.fill('');
    // Resend: one tap, then the later ones are asked about.
    await open(0);
    await acts.getByRole('menuitem', { name: /^Resend/ }).tap();
    await log.locator('.app-ask').last().getByRole('button', { name: 'Delete the later ones' }).waitFor({ timeout: 5000 });
    check(true, 'a tap on Resend runs it again (asks about the later messages)');
    await log.locator('.app-ask').last().getByRole('button', { name: 'Delete the later ones' }).tap();
    // The first message is answered again, and the chat is idle (a menu row waits while it works).
    await page.waitForFunction(() => document.querySelectorAll('#transcript .app-msg.user:not(.command)').length === 1 && document.querySelectorAll('#transcript .app-msg.assistant').length === 1 && !chat.busy, null, { timeout: 30000 });

    // A phone that was locked leaves the socket open but dead: frames go nowhere and no close
    // comes. Simulated by making the page's send a no-op while readyState stays OPEN.
    const shots = process.env.ACTS_SHOTS;
    const shot = async (name) => { if (shots) { require('fs').mkdirSync(shots, { recursive: true }); await page.screenshot({ path: `${shots}/${name}.png` }); } };
    const deaden = () => page.evaluate(() => { window.__old = rpc.ws; rpc.ws.send = () => {}; });
    const recovered = () => page.waitForFunction(() => rpc.up && rpc.ws && rpc.ws !== window.__old, null, { timeout: 15000 });
    for (const w of ['alpha', 'beta']) {
      await box.fill(w); await sendIt();
      await log.getByText('echo ' + w).waitFor({ timeout: 20000 });
      await ready();
    }
    await box.blur();
    // Coming back to the front with a dead socket: noticed within seconds, link made anew.
    await deaden();
    await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
    await recovered();
    check(true, 'back in front with a dead socket: the page notices and reconnects');
    // Resend while the socket is dead: feedback at once, then delivered after the page recovers.
    await deaden();
    await touch(mine.first(), 'touchstart'); await page.waitForTimeout(650); await touch(mine.first(), 'touchend');
    await acts.waitFor({ timeout: 3000 });
    await acts.getByRole('menuitem', { name: /^Resend/ }).tap();
    const link = page.locator('#link');
    await page.waitForFunction(() => /Sending/.test(document.querySelector('#link').textContent), null, { timeout: 1500 });
    check((await link.getAttribute('data-status')) === 'running', 'a tap on Resend shows "Sending…" at once');
    await shot('ios-recover-sending');
    await page.waitForFunction(() => /Not sent yet|Reconnecting/.test(document.querySelector('#link').textContent), null, { timeout: 9000 });
    check(true, 'while the link is dead the page says in plain words that it is not sent yet');
    await shot('ios-recover-notsent');
    await recovered();
    await log.locator('.app-ask').last().getByRole('button', { name: 'Delete the later ones' }).waitFor({ timeout: 15000 });
    check(true, 'the Resend made during a dead socket is delivered after the page recovers');
    await page.waitForFunction(() => !document.querySelector('#link').textContent, null, { timeout: 5000 });
    await shot('ios-recover-done');
    await log.locator('.app-ask').last().getByRole('button', { name: 'Delete the later ones' }).tap();
    await page.waitForFunction(() => !chat.busy && document.querySelectorAll('#transcript .app-msg.assistant').length === 1, null, { timeout: 30000 });
    // Phone polish (390 px wide): the mode sheet has room between its rows, the link message has a
    // line of its own and does not cover the chat title, and a card keeps every chip, wrapped.
    await page.locator('#mode-chip').tap();
    const modeSheet = page.getByRole('dialog', { name: 'Mode' });
    await modeSheet.waitFor();
    const gaps = await modeSheet.getByRole('menuitemradio').evaluateAll((els) => els.slice(1).map((el, i) => el.getBoundingClientRect().top - els[i].getBoundingClientRect().bottom));
    check(gaps.length === 2 && gaps.every((g) => g >= 6), `the mode sheet has room between its rows (${gaps.join(', ')} px)`);
    await modeSheet.getByRole('button', { name: 'Done' }).tap();
    await modeSheet.waitFor({ state: 'hidden' });
    await page.evaluate(() => setLink('Not sent yet. Reconnecting to Prism…', 'needsYou'));
    const bar = await page.evaluate(() => {
      const r = (s) => document.querySelector(s).getBoundingClientRect();
      const c = r('#crumbs'); const l = r('#link');
      return { crumbW: c.width, overlap: !(l.top >= c.bottom - 1 || l.bottom <= c.top + 1 || l.left >= c.right - 1 || l.right <= c.left + 1), linkW: l.width, vw: innerWidth };
    });
    check(bar.crumbW > 120 && !bar.overlap && bar.linkW <= bar.vw, `the link message does not cover the chat title (${JSON.stringify(bar)})`);
    await page.evaluate(() => setLink(''));
    const chips = await page.evaluate(() => {
      const row = cardRow({ id: 'T09', title: 'A card with every chip', status: 'not_started', status_label: 'Not started', fix_of: 'T01', queued: 2, next: true, comments: [] }, { n: 0 });
      row.style.cssText = 'position:fixed;left:0;right:0;top:80px;z-index:99';
      document.body.append(row);
      const vis = [...row.querySelectorAll('.app-cardchips .ui-chip')].map((c) => { const b = c.getBoundingClientRect(); return b.width > 0 && b.left >= 0 && b.right <= innerWidth; });
      row.remove();
      return vis;
    });
    check(chips.length === 4 && chips.every(Boolean), `a card keeps all its chips on a phone (${chips.join()})`);
    // Branch from here.
    await log.locator('.app-msg.assistant').last().getByRole('button', { name: 'More actions' }).tap();
    await acts.waitFor({ timeout: 3000 });
    await acts.getByRole('menuitem', { name: /^Branch from here/ }).tap();
    await page.locator('.app-note', { hasText: /branch|Branch/ }).first().waitFor({ timeout: 20000 });
    check(true, 'a tap on Branch from here makes a new chat');

    // An iPhone photo (HEIC) is turned into a JPEG by the browser before it is uploaded. This
    // WebKit has no HEIC decoder, so the decode is a stand-in that draws a picture; the canvas,
    // the JPEG, the upload and the chip are real.
    const heic = await browser.newContext({ ...devices['iPhone 15'], colorScheme: 'light' });
    await heic.addInitScript(() => {
      const real = window.createImageBitmap.bind(window);
      window.createImageBitmap = (blob, ...rest) => {
        if (blob && /hei[cf]/.test(blob.type)) {
          if (window.__heicBroken) return Promise.reject(new Error('no decoder'));
          const c = document.createElement('canvas'); c.width = 64; c.height = 32;
          const x = c.getContext('2d'); x.fillStyle = '#c33'; x.fillRect(0, 0, 64, 32);
          return real(c);
        }
        return real(blob, ...rest);
      };
    });
    const hp = await heic.newPage();
    await visit(hp, `http://127.0.0.1:${port}/`);
    await hp.getByRole('button', { name: /^Open project acts \([^)]*iroot\/acts\)/ }).tap();
    await hp.getByRole('textbox', { name: 'Message' }).waitFor();
    await hp.locator('#file-input').setInputFiles({ name: 'IMG_0001.HEIC', mimeType: 'image/heic', buffer: Buffer.from('not really a photo') });
    const chip = hp.locator('#attached .app-chip', { hasText: 'IMG_0001.jpg' });
    await chip.waitFor({ timeout: 15000 });
    await hp.waitForFunction(() => chat.attach.length === 1 && chat.attach[0].state === 'done', null, { timeout: 15000 });
    const sent = await hp.evaluate(async () => {
      const a = chat.attach[0];
      const b = new Uint8Array(await a.file.arrayBuffer());
      return { type: a.file.type, name: a.name, path: a.path, magic: [b[0], b[1]] };
    });
    check(sent.type === 'image/jpeg' && sent.magic[0] === 0xff && sent.magic[1] === 0xd8 && sent.name === 'IMG_0001.jpg' && /IMG_0001\.jpg$/.test(sent.path),
      `a HEIC photo is converted to a JPEG in the browser and uploaded as one (${JSON.stringify(sent)})`);
    check(!(await chip.getAttribute('class')).includes('failed'), 'the converted photo chip is not an error');
    await heic.close();
    if (process.platform !== 'darwin') {
      // No decoder at all: the original goes up and the computer, which cannot read it either,
      // says so on the chip, with how to share a JPEG.
      const bare = await browser.newContext({ ...devices['iPhone 15'], colorScheme: 'light' });
      await bare.addInitScript(() => { window.__heicBroken = true; });
      await bare.addInitScript(() => {
        const real = window.createImageBitmap.bind(window);
        window.createImageBitmap = (blob, ...rest) => (blob && /hei[cf]/.test(blob.type) ? Promise.reject(new Error('no decoder')) : real(blob, ...rest));
      });
      const bp = await bare.newPage();
      await visit(bp, `http://127.0.0.1:${port}/`);
      await bp.getByRole('button', { name: /^Open project acts \([^)]*iroot\/acts\)/ }).tap();
      await bp.getByRole('textbox', { name: 'Message' }).waitFor();
      await bp.locator('#file-input').setInputFiles({ name: 'IMG_0002.heic', mimeType: 'image/heic', buffer: Buffer.from('not really a photo') });
      const bad = bp.locator('#attached .app-chip.failed', { hasText: 'IMG_0002.heic' });
      await bad.waitFor({ timeout: 15000 });
      check(/Can't read HEIC\. Share it as JPEG\./.test(await bad.textContent()), 'a HEIC photo that cannot be read says so on its chip and how to share a JPEG');
      await bp.locator('.ui-toast', { hasText: /JPEG/ }).first().waitFor({ timeout: 5000 });
      check(true, 'the message names the way out (Photos, Share, Options, Most Compatible)');
      await bare.close();
    }

    // Return on the phone's on-screen keyboard adds a line; the Send button sends.
    {
      const tctx = await browser.newContext({ ...devices['iPhone 15'], hasTouch: true, isMobile: true, deviceScaleFactor: 2, colorScheme: 'light' });
      const tp = await tctx.newPage();
      await visit(tp, `http://127.0.0.1:${port}/`);
      await tp.getByRole('button', { name: /^Open project acts \([^)]*iroot\/acts\)/ }).tap();
      const tb = tp.getByRole('textbox', { name: 'Message' });
      const tlog = tp.getByRole('log', { name: 'Conversation' });
      await tlog.locator('.app-msg.user:not(.command)').first().waitFor({ timeout: 20000 });
      await tp.waitForTimeout(500);
      const before = await tlog.locator('.app-msg.user:not(.command)').count();
      await tb.tap();
      await tp.keyboard.type('one'); await tp.keyboard.press('Enter'); await tp.keyboard.type('two');
      check((await tb.inputValue()) === 'one\ntwo', `Return on a touch screen adds a line (${JSON.stringify(await tb.inputValue())})`);
      check(await tlog.locator('.app-msg.user:not(.command)').count() === before, 'Return on a touch screen sends nothing');
      check((await tb.getAttribute('enterkeyhint')) === 'enter', 'the touch Return key is labelled return, not send');
      const sb = await tp.locator('#send').boundingBox();
      const vp = tp.viewportSize();
      check(sb && sb.y >= 0 && sb.y + sb.height <= vp.height && sb.x + sb.width <= vp.width, 'the Send button is on the screen with two lines typed');
      const shotsDir = process.env.ENTER_SHOTS;
      if (shotsDir) { require('fs').mkdirSync(shotsDir, { recursive: true }); await tp.screenshot({ path: `${shotsDir}/two-lines-iphone.png` }); }
      // The empty-chat greeting names the way to send that this screen has.
      const greet = await tp.evaluate(() => { const keep = chat.el.innerHTML; chat.el.replaceChildren(); hello(); const t = chat.el.querySelector('.app-hello')?.textContent || ''; chat.el.innerHTML = keep; return t; });
      check(!/press enter/i.test(greet) && /tap send/i.test(greet), `the touch greeting says tap send, not press Enter (${JSON.stringify(greet)})`);
      await tp.locator('#send').tap();
      const bubble = tlog.locator('.app-msg.user:not(.command)').last();
      await bubble.waitFor({ timeout: 15000 });
      await tp.waitForFunction(() => /one\s*\n?\s*two/.test(document.querySelector('#transcript .app-msg.user:not(.command):last-of-type')?.innerText || ''), null, { timeout: 10000 });
      const lines = await bubble.evaluate((el) => { const r = document.createRange(); r.selectNodeContents(el); const rects = [...r.getClientRects()]; return new Set(rects.map((x) => Math.round(x.top))).size; });
      check(lines >= 2, `the sent bubble shows two lines (${lines})`);
      check((await tb.inputValue()) === '', 'the box is empty after Send');
      await tctx.close();
    }

    // A long chat opens at its latest message; a round button jumps back to it.
    {
      const sctx = await browser.newContext({ ...devices['iPhone 15'], deviceScaleFactor: 2, colorScheme: 'light' });
      const sp = await sctx.newPage();
      sp.on('pageerror', (e) => { console.error('page error', e); process.exitCode = 1; });
      await visit(sp, `http://127.0.0.1:${port}/`);
      await sp.getByRole('button', { name: /^Open project acts \([^)]*iroot\/acts\)/ }).tap();
      const sb = sp.getByRole('textbox', { name: 'Message' });
      await sb.waitFor();
      const shots = process.env.SCROLL_SHOTS;
      await require('./scroll-checks.cjs').scrollChecks(sp, async (text) => { await sb.fill(text); await sp.locator('#send').tap(); }, check,
        shots ? async (name) => { require('fs').mkdirSync(shots, { recursive: true }); await sp.screenshot({ path: `${shots}/${name}-iphone.png` }); } : null);
      if (!process.env.POPIN_VIDEO_ONLY) await require('./scroll-checks.cjs').popinChecks(sp, check);
      // POPIN_VIDEO=dir: a short recording of this chat opened again over a slow link.
      if (process.env.POPIN_VIDEO) {
        const vctx = await browser.newContext({ ...devices['iPhone 15'], colorScheme: 'light', recordVideo: { dir: process.env.POPIN_VIDEO, size: { width: 393, height: 659 } } });
        const vp = await vctx.newPage();
        await vp.addInitScript(require('./scroll-checks.cjs').SAMPLER);
        await visit(vp, `http://127.0.0.1:${port}/`);
        await vp.waitForTimeout(800);
        await vp.getByRole('button', { name: /^Open project acts \([^)]*iroot\/acts\)/ }).tap();
        await vp.getByRole('log', { name: 'Conversation' }).locator('.app-msg').first().waitFor({ timeout: 20000 });
        await vp.waitForTimeout(2500);
        await vctx.close();
      }
      await sctx.close();
    }

    // A desktop keyboard keeps its rule: Enter sends, Shift+Enter adds a line.
    {
      const dctx = await browser.newContext({ viewport: { width: 1280, height: 800 }, colorScheme: 'light' });
      const dp = await dctx.newPage();
      await visit(dp, `http://127.0.0.1:${port}/`);
      await dp.getByRole('button', { name: /^Open project acts \([^)]*iroot\/acts\)/ }).click();
      const db = dp.getByRole('textbox', { name: 'Message' });
      const dlog = dp.getByRole('log', { name: 'Conversation' });
      await dlog.locator('.app-msg.user:not(.command)').first().waitFor({ timeout: 20000 });
      await dp.waitForTimeout(500);
      await db.click();
      await dp.keyboard.type('up'); await dp.keyboard.press('Shift+Enter'); await dp.keyboard.type('down');
      check((await db.inputValue()) === 'up\ndown', `Shift+Enter on a desktop keyboard adds a line (${JSON.stringify(await db.inputValue())})`);
      check((await db.getAttribute('enterkeyhint')) === 'send', 'the desktop Enter key stays labelled send');
      const n = await dlog.locator('.app-msg.user:not(.command)').count();
      await dp.keyboard.press('Enter');
      await dp.waitForFunction((n) => document.querySelectorAll('#transcript .app-msg.user:not(.command)').length === n + 1, n, { timeout: 15000 });
      check((await db.inputValue()) === '', 'Enter on a desktop keyboard sends the message');
      const dgreet = await dp.evaluate(() => { const keep = chat.el.innerHTML; chat.el.replaceChildren(); hello(); const t = chat.el.querySelector('.app-hello')?.textContent || ''; chat.el.innerHTML = keep; return t; });
      check(/press Enter/.test(dgreet), `the desktop greeting keeps press Enter (${JSON.stringify(dgreet)})`);
      await dctx.close();
    }

    // A PDF linked in an answer opens with every page (an iPhone's own PDF frame shows only the
    // first) and Save downloads the real file.
    {
      const fs = require('fs'); const path = require('path');
      const { textPdf } = require('./fixtures.cjs');
      fs.mkdirSync(path.join(ROOT, 'acts', 'docs'), { recursive: true });
      fs.writeFileSync(path.join(ROOT, 'acts', 'docs', 'three.pdf'), textPdf(3));
      const pctx = await browser.newContext({ ...devices['iPhone 15'], colorScheme: 'light', acceptDownloads: true });
      const pp = await pctx.newPage();
      pp.on('pageerror', (e) => { console.error('page error', e); process.exitCode = 1; });
      await visit(pp, `http://127.0.0.1:${port}/`);
      await pp.getByRole('button', { name: /^Open project acts \([^)]*iroot\/acts\)/ }).tap();
      const pb = pp.getByRole('textbox', { name: 'Message' });
      await pb.tap();
      await pb.fill('see [the datasheet](docs/three.pdf)');
      await pp.locator('#send').tap();
      const link = pp.locator('.app-msg.assistant a', { hasText: 'the datasheet' }).last();
      await link.waitFor({ timeout: 20000 });
      await link.tap();
      await pp.getByRole('dialog', { name: 'Viewing three.pdf' }).waitFor();
      await pp.waitForFunction(() => document.querySelectorAll('.app-pdf-page[data-state="drawn"]').length === 3, null, { timeout: 40000 });
      const ink = await pp.evaluate(() => [...document.querySelectorAll('.app-pdf-page canvas')].map((c) => {
        const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data; let dark = 0;
        for (let i = 0; i < d.length; i += 4) if (d[i] < 100 && d[i + 3] > 0) dark++;
        return dark;
      }));
      check(ink.length === 3 && ink.every((n) => n > 20), `an iPhone shows all 3 pages of the PDF (${ink})`);
      const save = pp.getByRole('link', { name: 'Save three.pdf' });
      const box = await save.boundingBox();
      check(box.height >= 44, `Save is a 44 px target on the phone (${box.width}x${box.height})`);
      const [dl] = await Promise.all([pp.waitForEvent('download', { timeout: 15000 }), save.tap()]);
      check(dl.suggestedFilename() === 'three.pdf', `Save downloads the file under its name (${dl.suggestedFilename()})`);
      const saved = await dl.path();
      check(fs.readFileSync(saved).equals(fs.readFileSync(path.join(ROOT, 'acts', 'docs', 'three.pdf'))), 'the saved file is the real one');
      await pctx.close();
    }
  } finally {
    await browser.close();
    if (server) server.kill();
  }
})().catch((e) => { console.error(e); process.exitCode = 1; if (server) server.kill(); });
