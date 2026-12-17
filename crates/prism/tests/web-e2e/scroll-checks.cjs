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
module.exports = { scrollChecks };
