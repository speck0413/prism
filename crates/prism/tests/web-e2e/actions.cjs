// The message actions at phone size (see run.sh): a long press opens the menu exactly once and
// never the phone's own selection; Select text gives one message its selection back; messages of
// an older record (no place sent, a topic file without session or message ids) still offer Edit,
// Resend and Branch from here, and they work.
const { chromium, devices } = require('playwright');
const { enter } = require('./enter.cjs');
const { spawn } = require('child_process');
const path = require('path');
const fs = require('fs');

const BIN = process.env.PRISM_BIN;
const ROOT = process.env.ACTS_ROOT;
const SHOTS = process.env.ACTS_SHOTS;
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

// The same project on the phone and in a fresh browser. Both the older failures and
// the answers are real calls, including the change of session on Resend and Edit.
async function earlierTries(browser, url) {
  const page = await browser.newPage({ ...devices['iPhone 13'] });
  await page.goto(url);
  await page.getByRole('button', { name: /^Open project garden/ }).click();
  const box = page.getByRole('textbox', { name: 'Message' });
  const log = page.getByRole('log', { name: 'Conversation' });
  const send = async (s) => { await box.fill(s); await enter(box); };
  const ready = () => page.getByText('Ready', { exact: true }).waitFor();
  const fail = async (s) => {
    fs.writeFileSync(path.join(process.env.PRISM_TEST_DIR, 'fail-next'), '');
    await send(s);
    await log.getByText(/That didn't work/).waitFor();
    await ready();
  };
  const act = async (name) => {
    await log.locator('.app-msg.user:not(.command)').last().click({ button: 'right' });
    await page.getByRole('menuitem', { name }).click();
  };
  await fail('garden');
  await act(/^Resend/);
  await log.getByText('echo garden').waitFor();
  await ready();
  await fail('seeds');
  await act(/^Edit/);
  await send('flowers');
  await log.locator('.app-msg.assistant').filter({ hasText: 'flowers' }).waitFor();
  await ready();
  await fail('still waiting');
  // The charge can arrive before the holder's result. Keep the second
  // retry unlinked until we deliver that notification to the open page.
  await page.evaluate(() => {
    const call = rpc.call.bind(rpc);
    rpc.call = async (method, params, notify, ms) => {
      if (method === 'ws.watch') {
        window.releaseAnswer = () => {
          rpc.call = call;
          notify('ws.event', { event: { type: 'session_event', event: { type: 'done' } } });
        };
      }
      const data = await call(method, params, notify, ms);
      if (method === 'runs' && data.earlier) delete data.earlier[3];
      return data;
    };
  });
  await box.blur();
  await page.locator('.ui-bottombar').getByRole('button', { name: 'Runs' }).click();
  const list = page.locator('.app-runs');
  await list.getByText(/5 calls · 2 failed/).waitFor();
  await page.evaluate(() => window.releaseAnswer());
  await list.getByText(/5 calls · 1 failed/).waitFor();
  check((await list.locator('.app-total').innerText()).includes('5 calls · 1 failed'), 'all calls count but only one still failed');
  check(await list.locator('.app-run[data-status=error][open]').count() === 1, 'only the unanswered message is red and open');
  const answers = list.locator('.app-run[data-status=ok]').filter({ hasText: '1 earlier try failed' });
  check(await answers.count() === 2 && !(await answers.first().evaluate((d) => d.open)), 'the resend and edit start folded under their answers');
  await answers.first().locator(':scope > summary').click();
  await answers.first().getByText('It ended with an error.').waitFor();
  await answers.first().getByText(/0 in, 0 out/).waitFor();
  check(await answers.first().getByText('It answered without using a tool.').count() === 1, 'only the successful call answered');
  await shot(page, 'runs-earlier-tries');
  await answers.first().locator('.app-raw summary').last().click();
  await answers.first().locator('.app-raw pre').filter({ hasText: 'offline' }).waitFor();
  await page.close();
  const home = await browser.newPage();
  await home.goto(url);
  await home.getByRole('button', { name: /^Open project garden, Failed/ }).waitFor();
  await home.close();
}

// A new browser joins the most recent live chat, including the branch above.
// Each simulated holder needs its own first message and its own action menu.
async function firstMessage(page, text) {
  await page.getByRole('button', { name: /^Open project acts \([^)]*aroot\/acts\)/ }).click();
  const box = page.getByRole('textbox', { name: 'Message' });
  await box.waitFor();
  await page.evaluate(() => newChat());
  await page.getByText('Ask about acts').waitFor();
  await box.fill(text); await enter(box);
  const log = page.getByRole('log', { name: 'Conversation' });
  await log.getByText('echo ' + text).waitFor({ timeout: 20000 });
  await page.getByText('Ready', { exact: true }).waitFor({ timeout: 20000 });
  const mine = log.locator('.app-msg.user:not(.command)');
  check(await mine.count() === 1 && await mine.getAttribute('data-text') === text, `only ${text} is in the new chat`);
  return mine;
}

(async () => {
  const browser = await chromium.launch();
  const port = await start();
  try {
    await earlierTries(browser, `http://127.0.0.1:${port}/`);
    const ctx = await browser.newContext({ ...devices['iPhone 13'], colorScheme: 'light' });
    const page = await ctx.newPage();
    page.on('pageerror', (e) => { console.error('page error', e); process.exitCode = 1; });
    await page.addInitScript(() => { window.copiedText = ''; });
    await page.goto(`http://127.0.0.1:${port}/`);
    await page.getByRole('button', { name: /^Open project acts \([^)]*aroot\/acts\)/ }).click();
    const box = page.getByRole('textbox', { name: 'Message' });
    const log = page.getByRole('log', { name: 'Conversation' });
    const mine = log.locator('.app-msg.user:not(.command)');
    const ready = () => page.getByText('Ready', { exact: true }).waitFor({ timeout: 20000 });
    for (const w of ['one', 'two', 'three']) {
      await box.fill(w); await enter(box);
      await log.getByText('echo ' + w).waitFor({ timeout: 20000 });
      await ready();
    }
    await box.blur();

    // No selection and no callout on a message at a touch: the long press is ours.
    const styles = await mine.first().evaluate((el) => ({ sel: getComputedStyle(el).userSelect || getComputedStyle(el).webkitUserSelect, callout: getComputedStyle(el).webkitTouchCallout }));
    check(styles.sel === 'none', `a message is not selectable at a touch (${JSON.stringify(styles)})`);

    // One long press opens exactly one menu, even with the contextmenu a long press also fires.
    await page.evaluate(() => { window.menus = 0; const f = window.msgMenu; window.msgMenu = (el) => { window.menus += 1; return f(el); }; });
    const touch = (loc, type, dx = 0) => loc.evaluate((el, [type, dx]) => {
      const r = el.getBoundingClientRect();
      const t = new Touch({ identifier: 3, target: el, clientX: r.x + 20 + dx, clientY: r.y + r.height / 2 });
      const ev = new TouchEvent(type, { touches: type === 'touchend' ? [] : [t], changedTouches: [t], bubbles: true, cancelable: true });
      el.dispatchEvent(ev);
      return ev.defaultPrevented;
    }, [type, dx]);
    const ctxmenu = (loc) => loc.evaluate((el) => { const ev = new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 30, clientY: 30 }); el.dispatchEvent(ev); return ev.defaultPrevented; });
    await touch(mine.nth(0), 'touchstart');
    await touch(mine.nth(0), 'touchmove', 4);
    await page.waitForTimeout(650);
    const held = await touch(mine.nth(0), 'touchmove', 5);
    await ctxmenu(mine.nth(0));
    const ended = await touch(mine.nth(0), 'touchend');
    await page.waitForTimeout(300);
    // A second press while the menu is open does nothing.
    await touch(mine.nth(1), 'touchstart'); await page.waitForTimeout(650); await touch(mine.nth(1), 'touchend');
    const counts = await page.evaluate(() => ({ menus: window.menus, open: document.querySelectorAll('dialog#msg-actions[open]').length }));
    check(counts.menus === 1 && counts.open === 1, `a single long press opens exactly one menu (${JSON.stringify(counts)})`);
    check(held && ended, 'after it opened, the touch is kept from the phone (move and end are prevented)');
    const acts = page.getByRole('menu', { name: 'Message actions' });
    const sheetSel = await page.locator('dialog#msg-actions').evaluate((d) => [d.querySelector('.ui-dialog-head'), d.querySelector('.ui-menu-item')].map((x) => getComputedStyle(x).userSelect));
    check(sheetSel.every((v) => v === 'none'), `the sheet's own words are never selectable (${sheetSel})`);
    await shot(page, 'long-press-menu');
    await page.keyboard.press('Escape');
    await acts.waitFor({ state: 'hidden' });
    // A right-click straight after works (a mouse is not a long press).
    await log.locator('.app-msg.assistant').last().click({ button: 'right' });
    await acts.waitFor({ timeout: 3000 });
    check(true, 'a right-click right after a long press still opens the menu');
    await page.keyboard.press('Escape');
    await acts.waitFor({ state: 'hidden' });
    // A finger that moves (a scroll) opens nothing.
    await touch(mine.nth(0), 'touchstart'); await touch(mine.nth(0), 'touchmove', 30); await page.waitForTimeout(650); await touch(mine.nth(0), 'touchend');
    check(await page.evaluate(() => window.menus) === 2, 'a finger that moves more than 10 px opens nothing');

    // Select text: that message takes the selection back until a tap lands outside it.
    await mine.nth(1).click({ button: 'right' });
    await acts.getByRole('menuitem', { name: /^Select text/ }).click();
    const st = await mine.nth(1).evaluate((el) => ({ cls: el.classList.contains('selectable'), sel: getComputedStyle(el).userSelect, text: String(getSelection()).trim() }));
    check(st.cls && st.sel === 'text' && st.text === 'two', `Select text makes that message selectable, its words selected (${JSON.stringify(st)})`);
    await shot(page, 'select-text');
    const prevented = await ctxmenu(mine.nth(1));
    check(!prevented && !(await acts.isVisible()), 'while it is selectable the phone keeps its own menu');
    await page.locator('#crumbs').click();
    check(!(await mine.nth(1).evaluate((el) => el.classList.contains('selectable'))), 'a tap outside ends Select text');

    // Keep as a rule: from a message, in one line that can be reworded, into the project's rules.
    const rulesFile = path.join(ROOT, 'acts', '.prism', 'memory.md');
    if (await page.locator('#nav-scrim').isVisible()) await page.locator('#nav-scrim').click({ position: { x: 370, y: 420 } });
    await mine.nth(1).click({ button: 'right' });
    await acts.getByRole('menuitem', { name: /^Keep as a rule/ }).click();
    const ruleBox = page.getByLabel('The rule');
    check((await ruleBox.inputValue()) === 'two', 'Keep as a rule starts from the message words');
    await ruleBox.fill('totals are always shown with two decimals');
    await shot(page, 'keep-rule');
    await page.getByRole('button', { name: 'Keep this rule' }).click();
    await page.locator('.ui-toast', { hasText: 'Kept as a rule' }).waitFor();
    check(fs.readFileSync(rulesFile, 'utf8') === '- totals are always shown with two decimals\n', 'the rule is one line in the rules file');
    // The agent proposes a rule: a card, nothing kept until the person taps Keep.
    const D = process.env.PRISM_TEST_DIR;
    fs.writeFileSync(`${D}/say.propose`, 'Done.\\nSIGNAL: rule dates are written as YYYY-MM-DD');
    await box.fill('propose'); await enter(box);
    await page.getByText('Keep this as a rule for every later chat and run?').waitFor({ timeout: 20000 });
    check(fs.readFileSync(rulesFile, 'utf8').split('\n').length === 2, 'a proposed rule is not kept before the tap');
    check(!(await log.innerText()).includes('SIGNAL: rule') && (await log.locator('.app-msg.assistant').last().getAttribute('data-text')) === 'Done.', 'the SIGNAL: rule line is not in the answer or its copy');
    await shot(page, 'rule-card');
    await page.getByRole('button', { name: 'Keep as a rule' }).click();
    await page.getByText('Kept as a rule: dates are written as YYYY-MM-DD').waitFor();
    check(fs.readFileSync(rulesFile, 'utf8') === '- totals are always shown with two decimals\n- dates are written as YYYY-MM-DD\n', 'the tap keeps the proposed rule');
    await ready();
    // A wide screen shows the same sheet.
    const wide = await browser.newContext({ viewport: { width: 1280, height: 800 }, colorScheme: 'light' });
    const wp = await wide.newPage();
    await wp.goto(`http://127.0.0.1:${port}/`);
    await wp.getByRole('button', { name: /^Open project acts \([^)]*aroot\/acts\)/ }).click();
    await wp.locator('#transcript .app-msg.user:not(.command)').first().waitFor({ timeout: 20000 });
    await wp.locator('#transcript .app-msg.user:not(.command)').first().click({ button: 'right' });
    await wp.getByRole('menuitem', { name: /^Keep as a rule/ }).click();
    await wp.screenshot({ path: path.join(SHOTS, 'wide-keep-rule.png') });
    await wide.close();
    await page.keyboard.press('Escape');

    // An older record: the topic file has no session or message ids, and the screen got no place
    // for the messages (as a session log from before the actions were sent).
    const topics = [];
    const walk = (d) => { for (const f of fs.readdirSync(d, { withFileTypes: true })) { const p = path.join(d, f.name); if (f.isDirectory()) walk(p); else if (/\/topics\/[^/]+\.md$/.test(p)) topics.push(p); } };
    walk(path.join(ROOT, 'acts', '.prism', 'chats'));
    for (const f of topics) fs.writeFileSync(f, fs.readFileSync(f, 'utf8').split('\n').filter((l) => !l.startsWith('<!-- prism-turn ')).join('\n'));
    check(topics.length >= 1 && topics.every((f) => !fs.readFileSync(f, 'utf8').includes('prism-turn')), `the topic file has no turn meta (${topics.length} file)`);
    await page.reload();
    await mine.nth(2).waitFor({ timeout: 20000 });
    await ready();
    const placed = await mine.evaluateAll((els) => els.map((e) => e.dataset.turn));
    check(placed.join(',') === '0,1,2,3', `after a reload the messages know their place again (${placed})`);
    await mine.evaluateAll((els) => els.forEach((e) => { delete e.dataset.turn; delete e.dataset.topic; delete e.dataset.cid; }));
    await mine.nth(0).click({ button: 'right' });
    const items = await acts.getByRole('menuitem').evaluateAll((els) => els.map((e) => (e.disabled ? '-' : '') + e.querySelector('.app-choice-main > span').textContent.trim() + ' / ' + (e.querySelector('.app-choice-cap') || { textContent: '' }).textContent));
    check(!items.some((t) => t.startsWith('-Edit') || t.startsWith('-Resend') || t.startsWith('-Branch')) && !items.join('|').includes('Not saved'), `an older message still offers Edit, Resend and Branch from here (${items.join(' | ')})`);
    await shot(page, 'older-message-menu');
    // Resend it: the later ones go; the session starts fresh, told where the earlier messages are.
    await acts.getByRole('menuitem', { name: /^Resend/ }).click();
    await log.locator('.app-ask').last().getByRole('button', { name: 'Delete the later ones' }).click();
    await ready();
    let left = [];
    for (let i = 0; i < 40; i++) { left = await mine.evaluateAll((els) => els.map((e) => e.dataset.text)); if (left.join('|') === 'one') break; await page.waitForTimeout(250); }
    check(left.join('|') === 'one' && await log.getByText('echo three').count() === 0, `Resend of an older message runs it again, the later ones gone (${left})`);
    await box.fill('four'); await enter(box);
    await log.getByText('echo four').waitFor({ timeout: 20000 });
    await ready();
    // Branch from an older message: a new chat with the conversation up to it.
    await mine.evaluateAll((els) => els.forEach((e) => { delete e.dataset.turn; delete e.dataset.cid; }));
    const last = log.locator('.app-msg.assistant').last();
    await last.click({ button: 'right' });
    await acts.getByRole('menuitem', { name: /^Branch from here/ }).click();
    // Wait for the new chat's saved note, beyond the short notice on the source chat.
    await log.locator('.app-note', { hasText: /Branched from/ }).waitFor({ timeout: 20000 });
    const copied = await mine.evaluateAll((els) => els.map((e) => e.dataset.text));
    check(copied.join('|') === 'one|four', `the branch opened with the chosen history (${copied})`);
    const branchFile = () => { topics.length = 0; walk(path.join(ROOT, 'acts', '.prism', 'chats')); return topics.map((f) => fs.readFileSync(f, 'utf8')); };
    const found = branchFile().filter((t) => t.includes('four')).length >= 2;
    check(found, 'Branch from here on an older message makes a new chat with the conversation up to it');
    await shot(page, 'older-message-branched');
    // A chat whose holder sends no topics (an older Prism's): every row that is off says why, in
    // one line, and none is a silent dead button.
    const bare = await browser.newContext({ ...devices['iPhone 13'], colorScheme: 'light' });
    await bare.addInitScript(() => {
      const Real = window.WebSocket;
      window.WebSocket = class extends Real {
        set onmessage(f) { super.onmessage = f && ((ev) => { if (typeof ev.data === 'string' && ev.data.includes('"type":"topics"')) return; f(ev); }); }
      };
    });
    const bp = await bare.newPage();
    await bp.goto(`http://127.0.0.1:${port}/`);
    const plain = await firstMessage(bp, 'plain');
    await plain.click({ button: 'right' });
    const rows = await bp.getByRole('menuitem').evaluateAll((els) => els.map((e) => ({ off: e.disabled, name: e.querySelector('.app-choice-main > span').textContent.trim(), cap: (e.querySelector('.app-choice-cap') || { textContent: '' }).textContent })));
    const off = rows.filter((r) => r.off);
    check(off.length >= 4 && off.every((r) => /updates itself when idle|another topic|Open this chat again/.test(r.cap)), `every row that is off says why (${rows.map((r) => (r.off ? '-' : '') + r.name + ' / ' + r.cap).join(' | ')})`);
    check(rows.some((r) => !r.off && r.name === 'Copy') && rows.some((r) => !r.off && r.name === 'Keep as a rule'), 'Copy and Keep as a rule stay on');
    await bare.close();
    // A chat whose record holds fewer messages than the page shows (an update restarted it from a
    // conversation it could not read): no number is guessed from the page; the rows say why.
    const short = await browser.newContext({ ...devices['iPhone 13'], colorScheme: 'light' });
    await short.addInitScript(() => {
      const Real = window.WebSocket;
      window.WebSocket = class extends Real {
        set onmessage(f) {
          super.onmessage = f && ((ev) => {
            if (typeof ev.data === 'string') {
              if (ev.data.includes('"type":"turn"')) return;
              if (ev.data.includes('"type":"topics"')) ev = new MessageEvent('message', { data: ev.data.replace(/"count":\d+/, '"count":0') });
            }
            f(ev);
          });
        }
      };
    });
    const sp = await short.newPage();
    await sp.goto(`http://127.0.0.1:${port}/`);
    const shorty = await firstMessage(sp, 'shorty');
    await shorty.click({ button: 'right' });
    const srows = await sp.getByRole('menuitem').evaluateAll((els) => els.map((e) => ({ off: e.disabled, name: e.querySelector('.app-choice-main > span').textContent.trim(), cap: (e.querySelector('.app-choice-cap') || { textContent: '' }).textContent })));
    const resend = srows.find((r) => r.name === 'Resend');
    check(resend && resend.off && /before this chat kept its messages/.test(resend.cap), `Resend of a message the record does not hold is off and says why (${srows.map((r) => (r.off ? '-' : '') + r.name).join(' | ')})`);
    await short.close();
    // A socket that stays open but carries nothing (a phone that was locked): a menu action says
    // it is sending, the page finds the link dead, reconnects, and the action is delivered.
    const half = await browser.newContext({ ...devices['iPhone 13'], colorScheme: 'light' });
    const hp = await half.newPage();
    await hp.goto(`http://127.0.0.1:${port}/`);
    const gamma = await firstMessage(hp, 'gamma');
    await hp.evaluate(() => { window.__old = rpc.ws; rpc.ws.send = () => {}; });
    await gamma.click({ button: 'right' });
    await hp.getByRole('menuitem', { name: /^Resend/ }).click();
    await hp.waitForFunction(() => /Sending/.test(document.querySelector('#link').textContent), null, { timeout: 1500 });
    check(true, 'a menu action on a dead socket shows "Sending…" at once');
    await hp.waitForFunction(() => rpc.up && rpc.ws !== window.__old && !chat.outbox.length, null, { timeout: 20000 });
    check(true, 'the page finds the dead socket, reconnects, and the action is delivered');
    await half.close();

    // The Share sheet of the phone (manifest share_target): a multipart POST to /share. The service
    // worker keeps it and the app asks which chat gets it; files become attachments and the text
    // and link go in the message box. (iOS Safari has no share_target; Chromium does.)
    const manifest = await (await fetch(`http://127.0.0.1:${port}/manifest.webmanifest`)).json();
    check(manifest.share_target && manifest.share_target.action === '/share' && manifest.share_target.method === 'POST'
      && manifest.share_target.enctype === 'multipart/form-data' && manifest.share_target.params.files[0].name === 'files', 'the manifest declares a share target that takes files by POST');
    const sharer = await browser.newContext({ ...devices['Pixel 7'], colorScheme: 'light' });
    const sp1 = await sharer.newPage();
    await sp1.goto(`http://127.0.0.1:${port}/`);
    await sp1.getByRole('button', { name: /^Open project garden/ }).click();
    await sp1.getByRole('textbox', { name: 'Message' }).waitFor();
    await sp1.evaluate(() => navigator.serviceWorker.ready);
    await sp1.waitForFunction(() => !!navigator.serviceWorker.controller, null, { timeout: 10000 });
    const share = (page, fields) => page.evaluate((fields) => {
      const f = document.createElement('form');
      f.method = 'post'; f.action = '/share'; f.enctype = 'multipart/form-data';
      for (const [k, v] of Object.entries(fields.text)) { const i = document.createElement('input'); i.type = 'hidden'; i.name = k; i.value = v; f.append(i); }
      const input = document.createElement('input');
      input.type = 'file'; input.name = 'files'; input.multiple = true;
      const dt = new DataTransfer();
      for (const [name, type, body] of fields.files) dt.items.add(new File([body], name, { type }));
      input.files = dt.files;
      f.append(input);
      document.body.append(f);
      f.submit();
    }, fields);
    const files = [['notes.txt', 'text/plain', 'shared notes'], ['photo.png', 'image/png', 'png-ish']];
    await share(sp1, { text: { title: 'A page', text: 'look at this', url: 'https://example.com/page' }, files });
    const sheetEl = sp1.getByRole('dialog', { name: 'Send this to…' });
    await sheetEl.waitFor({ timeout: 15000 });
    check(sp1.url() === `http://127.0.0.1:${port}/`, 'the app drops the share id from the address');
    const said = await sheetEl.textContent();
    check(/notes\.txt, photo\.png/.test(said) && /look at this/.test(said), 'the sheet says what was shared');
    const shareRows = await sheetEl.getByRole('menuitem').allTextContents();
    check(shareRows[0].startsWith('New chat'), `the sheet offers New chat first (${shareRows.join(' | ')})`);
    await shot(sp1, 'share-sheet');
    await sheetEl.getByRole('menuitem', { name: /^New chat/ }).click();
    const text = await sp1.getByRole('textbox', { name: 'Message' }).inputValue();
    check(text === 'look at this\nhttps://example.com/page', `the text and link are in the message box, unsent (${JSON.stringify(text)})`);
    await sp1.waitForFunction(() => chat.attach.length === 2 && chat.attach.every((a) => a.state === 'done'), null, { timeout: 15000 });
    const chips = await sp1.locator('#attached .app-chip').allTextContents();
    check(chips.some((c) => c.includes('notes.txt')) && chips.some((c) => c.includes('photo.png')), `both files are attachments of the draft (${chips.join(' | ')})`);
    check(await sp1.evaluate(() => !chat.id && !document.querySelector('#transcript .app-msg.user')), 'nothing was sent: it is a draft');
    await shot(sp1, 'share-draft');
    // The share is gone from the phone once read, and a second share can pick an existing chat.
    check(await sp1.evaluate(async () => (await (await caches.open('prism-share')).keys()).length === 0), 'a read share is removed from the phone');
    await share(sp1, { text: { title: '', text: 'second one', url: '' }, files: [] });
    await sheetEl.waitFor({ timeout: 15000 });
    const existing = sheetEl.getByRole('menuitem').nth(1);
    if (await existing.count()) {
      await existing.click();
      await sp1.waitForFunction(() => document.querySelector('#message').value.includes('second one'), null, { timeout: 15000 });
      check(true, 'picking an existing chat puts the shared text in its message box');
    } else {
      await sheetEl.getByRole('menuitem', { name: /^New chat/ }).click();
    }
    await sharer.close();
    // No worker took the POST (a browser with none): the server sends the app back and it says so.
    const noWorker = await browser.newContext({ ...devices['Pixel 7'], serviceWorkers: 'block' });
    const pp = await noWorker.newPage();
    await pp.goto(`http://127.0.0.1:${port}/`);
    await share(pp, { text: { title: 't', text: 'x', url: '' }, files });
    await pp.locator('.ui-toast', { hasText: /share didn't reach Prism/ }).waitFor({ timeout: 15000 });
    check(true, 'a share no service worker took is answered by the server and the app says so');
    await noWorker.close();
  } finally {
    await browser.close();
    if (server) server.kill();
  }
})().catch((e) => { console.error(e); process.exitCode = 1; if (server) server.kill(); });
