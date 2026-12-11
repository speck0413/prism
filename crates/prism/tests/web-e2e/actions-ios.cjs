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
    await page.goto(`http://127.0.0.1:${port}/`);
    await page.getByRole('button', { name: /^Open project acts/ }).tap();
    const box = page.getByRole('textbox', { name: 'Message' });
    const log = page.getByRole('log', { name: 'Conversation' });
    const mine = log.locator('.app-msg.user:not(.command)');
    const acts = page.getByRole('menu', { name: 'Message actions' });
    const ready = () => page.getByText('Ready', { exact: true }).waitFor({ timeout: 20000 });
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
      await box.fill(`m${i} ${long.repeat(3)}`); await box.press('Enter');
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
        await box.fill('m0 edited'); await box.press('Enter');
      }
      const card = log.locator('.app-ask').last();
      await card.waitFor({ timeout: 10000 });
      await page.waitForTimeout(300);
      check(await inView(card), `after ${word} on the first message of a long chat the question is on the screen`);
      await card.getByRole('button', { name: 'Delete the later ones' }).tap();
      await ready();
      await box.blur();
      if (word === 'Resend') for (let i = 1; i < 4; i++) { await box.fill(`m${i} ${long.repeat(3)}`); await box.press('Enter'); await log.getByText(`echo m${i} `).waitFor({ timeout: 20000 }); await ready(); }
    }
    await box.blur();
    for (const w of ['one', 'two', 'three']) {
      await box.fill(w); await box.press('Enter');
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
    // Edit: one tap.
    await open(1);
    await acts.getByRole('menuitem', { name: /^Edit/ }).tap();
    await acts.waitFor({ state: 'hidden', timeout: 3000 });
    check((await box.inputValue()) === 'two' && await page.locator('#editbar').isVisible(), 'a tap on Edit puts the message in the box with the edit bar');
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
    // Branch from here.
    await log.locator('.app-msg.assistant').last().getByRole('button', { name: 'More actions' }).tap();
    await acts.waitFor({ timeout: 3000 });
    await acts.getByRole('menuitem', { name: /^Branch from here/ }).tap();
    await page.locator('.app-note', { hasText: /branch|Branch/ }).first().waitFor({ timeout: 20000 });
    check(true, 'a tap on Branch from here makes a new chat');
  } finally {
    await browser.close();
    if (server) server.kill();
  }
})().catch((e) => { console.error(e); process.exitCode = 1; if (server) server.kill(); });
