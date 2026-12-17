// A chat with enough history to scroll: it opens at the latest message (also after a reload),
// scrolling up shows the round "jump to latest" button, tapping it reaches the bottom and hides it.
// `send(text)` types the text in the message box and sends it; `shot(name)` saves a screenshot.
async function scrollChecks(page, send, check, shot) {
  const log = page.getByRole('log', { name: 'Conversation' });
  const mine = log.locator('.app-msg.user:not(.command)');
  const jump = page.getByRole('button', { name: 'Jump to the latest message' });
  const gap = () => page.evaluate(() => { const t = document.querySelector('#transcript'); return Math.round(t.scrollHeight - t.scrollTop - t.clientHeight); });
  const tall = (w) => Array.from({ length: 14 }, (_, i) => `${w} line ${i + 1}`).join('\n');
  for (const w of ['alpha', 'beta', 'gamma']) {
    const n = await mine.count();
    await send(tall(w));
    await page.waitForFunction((n) => document.querySelectorAll('#transcript .app-msg.user:not(.command)').length > n, n, { timeout: 20000 });
  }
  await page.getByText('Ready', { exact: true }).waitFor({ timeout: 20000 });
  await page.waitForFunction(() => { const t = document.querySelector('#transcript'); return t.scrollHeight > t.clientHeight * 2; });
  await page.waitForFunction(() => { const t = document.querySelector('#transcript'); return t.scrollHeight - t.scrollTop - t.clientHeight < 5; }, null, { timeout: 5000 }).catch(() => {});
  check(await gap() < 5, `a chat that grows follows its latest message (${await gap()}px from the bottom)`);
  check(await jump.isHidden(), 'at the bottom the jump button is hidden');

  await page.reload();
  await log.locator('.app-msg').first().waitFor({ timeout: 20000 });
  await page.getByText('Ready', { exact: true }).waitFor({ timeout: 20000 });
  await page.waitForTimeout(800);
  check(await page.evaluate(() => { const t = document.querySelector('#transcript'); return t.scrollHeight > t.clientHeight * 2; }), 'the reloaded chat is longer than two screens');
  check(await gap() < 5, `a reloaded chat opens at its latest message (${await gap()}px from the bottom)`);
  check(await jump.isHidden(), 'the jump button is hidden at the bottom after a reload');

  // Leaving the Chat tab and coming back lands at the latest message again.
  await page.evaluate(() => { show('home'); });
  await page.waitForTimeout(300);
  await page.evaluate(() => { show('chat'); });
  await page.waitForTimeout(800);
  check(await gap() < 5, `returning to the Chat tab lands at the latest message (${await gap()}px from the bottom)`);
  // Content that grows after it was drawn (an image, a highlighted block) keeps the bottom in view.
  await page.evaluate(() => { const d = document.createElement('div'); d.className = 'app-msg assistant'; d.style.height = '0px'; document.querySelector('#transcript').append(d); setTimeout(() => { d.style.height = '600px'; }, 200); });
  await page.waitForTimeout(800);
  check(await gap() < 5, `content that grows later is followed (${await gap()}px from the bottom)`);
  await page.evaluate(() => { const t = document.querySelector('#transcript'); t.scrollTop = 0; });
  await jump.waitFor({ state: 'visible', timeout: 5000 });
  check(await jump.isVisible(), 'scrolling up shows the jump button');
  const b = await jump.boundingBox();
  const send_ = await page.locator('#send').boundingBox();
  const vp = page.viewportSize();
  check(b && b.y >= 0 && b.y + b.height <= send_.y && b.x + b.width <= vp.width, 'the jump button sits above the message box');
  if (shot) await shot('jump-button');
  await jump.click();
  await page.waitForFunction(() => { const t = document.querySelector('#transcript'); return t.scrollHeight - t.scrollTop - t.clientHeight < 5; }, null, { timeout: 8000 });
  check(await gap() < 5, 'tapping the jump button reaches the latest message');
  await jump.waitFor({ state: 'hidden', timeout: 5000 });
  check(await jump.isHidden(), 'and the button hides again');
  // Following resumed: a new message keeps the bottom.
  const n = await mine.count();
  await send('one more');
  await page.waitForFunction((n) => document.querySelectorAll('#transcript .app-msg.user:not(.command)').length > n, n, { timeout: 20000 });
  await page.waitForTimeout(500);
  check(await gap() < 5, 'after jumping, new messages are followed again');
}

// A reopened chat pops in: no frame shows the history scrolling by. A sampler records, on every
// animation frame from the start of each page load, whether the transcript is visible, how many
// messages it holds and how far it is from the bottom.
const SAMPLER = () => {
  // A phone's link brings the history in pieces: every frame from the server reaches the page a
  // few milliseconds after the one before it.
  const Real = window.WebSocket;
  const queue = []; let busy = false;
  const pump = () => {
    const next = queue.shift();
    if (!next) { busy = false; return; }
    busy = true;
    next();
    setTimeout(pump, 5);
  };
  window.WebSocket = class extends Real {
    constructor(...a) {
      super(...a);
      const handlers = new Set();
      super.addEventListener('message', (ev) => { queue.push(() => { for (const h of handlers) h.call(this, ev); }); if (!busy) pump(); });
      this.addEventListener = (type, fn, o) => (type === 'message' ? handlers.add(fn) : super.addEventListener(type, fn, o));
      Object.defineProperty(this, 'onmessage', { set: (fn) => { handlers.clear(); if (fn) handlers.add(fn); }, get: () => null });
    }
  };
  window.__frames = [];
  const tick = () => {
    const t = document.querySelector('#transcript');
    if (t && window.__frames.length < 4000) {
      const sec = t.closest('section');
      const vis = getComputedStyle(t).visibility === 'visible' && !(sec && sec.hidden) && t.clientHeight > 0;
      window.__frames.push({ vis, msgs: t.querySelectorAll('.app-msg').length, h: t.scrollHeight, gap: Math.round(t.scrollHeight - t.scrollTop - t.clientHeight), ch: t.clientHeight });
    }
    requestAnimationFrame(tick);
  };
  requestAnimationFrame(tick);
};
async function frames(page) { return page.evaluate(() => window.__frames || []); }
// Visible frames that hold messages must already sit at the bottom, and the first of them must
// already be as tall as the finished chat (nothing grows in front of the person).
function judge(check, what, fr) {
  const shown = fr.filter((f) => f.vis && f.msgs > 0);
  const last = fr[fr.length - 1] || { h: 0, ch: 1 };
  check(shown.length > 0 && last.h > last.ch * 2, `${what}: the history becomes visible`);
  const worst = shown.reduce((m, f) => Math.max(m, f.gap), 0);
  check(worst <= 6, `${what}: no visible frame is away from the bottom (worst ${worst}px of ${shown.length} frames)`);
  const first = shown[0] || { h: 0 };
  check(first.h >= last.h * 0.95, `${what}: the first visible frame is already the whole chat (${first.h} of ${last.h}px)`);
}
async function popinChecks(page, check) {
  await page.addInitScript(SAMPLER);
  const t0 = Date.now();
  await page.reload();
  await page.getByRole('log', { name: 'Conversation' }).locator('.app-msg').first().waitFor({ timeout: 20000 });
  await page.getByText('Ready', { exact: true }).waitFor({ timeout: 20000 });
  await page.waitForTimeout(800);
  judge(check, 'a reloaded chat', await frames(page));
  check(Date.now() - t0 < 10000, 'and it appears within a reasonable time');
  // Another chat and back.
  const old = await page.evaluate(() => ({ id: chat.topics && chat.topics.chat, session: chat.id }));
  await page.evaluate(() => { newChat(); });
  await page.waitForTimeout(500);
  await page.evaluate(() => { window.__frames = []; });
  await page.evaluate((o) => { switchChat(o); }, old);
  await page.getByRole('log', { name: 'Conversation' }).locator('.app-msg').first().waitFor({ timeout: 20000 });
  await page.waitForTimeout(800);
  judge(check, 'a chat switched to', await frames(page));
  // Away from the Chat tab and back.
  await page.evaluate(() => { show('home'); });
  await page.waitForTimeout(300);
  await page.evaluate(() => { window.__frames = []; });
  await page.evaluate(() => { show('chat'); });
  await page.waitForTimeout(800);
  judge(check, 'returning to the Chat tab', await frames(page));
}
module.exports = { scrollChecks, popinChecks, SAMPLER };
