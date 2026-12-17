// The phone-size end-to-end run of `prism web` (see run.sh, which sets up the fake claude and the
// environment). Starts the server, drives the page like a person on an iPhone, restarts the
// server mid-conversation, and saves a screenshot per step to $WEB_SHOTS.
const { webkit, chromium, devices } = require('playwright');
const { enter } = require('./enter.cjs');
const { spawn } = require('child_process');
const path = require('path');
const fs = require('fs');

const BIN = process.env.PRISM_BIN;
const ROOT = process.env.WEB_ROOT;
const SHOTS = process.env.WEB_SHOTS;
let server = null;

function start(port) {
  return new Promise((resolve, reject) => {
    const p = spawn(BIN, ['web', '--listen', `127.0.0.1:${port}`, '--root', ROOT], { stdio: ['ignore', 'pipe', 'inherit'], env: { ...process.env, HOME: process.env.WEB_HOME } });
    let out = '';
    const timer = setTimeout(() => reject(new Error('prism web did not start: ' + out)), 15000);
    p.stdout.on('data', (d) => {
      out += d;
      const m = out.match(/open http:\/\/127\.0\.0\.1:(\d+)\//);
      if (m) { clearTimeout(timer); server = p; resolve(Number(m[1])); }
    });
    p.on('exit', (c) => { clearTimeout(timer); if (!server || server === p) reject(new Error('prism web exited ' + c + ': ' + out)); });
  });
}
function stop() {
  return new Promise((resolve) => {
    if (!server) return resolve();
    const p = server;
    server = null;
    p.removeAllListeners('exit');
    p.on('exit', () => resolve());
    p.kill('SIGTERM');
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

async function composerBounds(page) {
  return page.locator('.app-composer > .app-box').evaluate((box) => {
    const b = box.getBoundingClientRect();
    const inside = (s) => {
      const r = box.querySelector(s).getBoundingClientRect();
      return r.width > 0 && r.left >= b.left - 1 && r.right <= b.right + 1 && r.top >= b.top - 1 && r.bottom <= b.bottom + 1;
    };
    const mode = box.querySelector('#mode-chip .lbl');
    return {
      send: inside('#send'), plus: inside('#attach-btn'), chip: inside('#model-chip'), mode: inside('#mode-chip'),
      visible: b.left >= 0 && b.right <= innerWidth, size: box.querySelector('#send').getBoundingClientRect().width,
      modelWidth: box.querySelector('#model-chip .lbl').clientWidth, modeFits: mode.scrollWidth <= mode.clientWidth + 1,
    };
  });
}

let page;
(async () => {
  const kind = process.env.WEB_BROWSER === 'webkit' ? webkit : chromium;
  const browser = await kind.launch();
  const port = await start(0);
  const url = `http://127.0.0.1:${port}/`;
  try {
    const ctx = await browser.newContext({ ...devices['iPhone 13'], colorScheme: 'light' });
    // Copy is checked by what the page hands the clipboard (kept as the last copied text).
    await ctx.addInitScript(() => {
      if (navigator.clipboard) navigator.clipboard.writeText = (t) => { window.copiedText = String(t); return Promise.resolve(); };
    });
    const clipboard = () => page.evaluate(() => window.copiedText);
    page = await ctx.newPage();
    page.on('pageerror', (e) => { console.error('page error', e); process.exitCode = 1; });
    await page.goto(url);

    // Dashboard: one card per project, the bottom tab bar.
    const demo = page.getByRole('button', { name: /^Open project demo/ });
    await demo.waitFor();
    await page.getByRole('button', { name: /^Open project other/ }).waitFor();
    // A project registered outside the server root and the home folder is listed like the others
    // (the root only limits where Add a project browses).
    await page.getByRole('button', { name: /^Open project faraway/ }).waitFor();
    // Every registered project is listed (the other runs' folders are registered too), so the chip
    // counts the four under the root and more.
    const idle = await page.getByRole('button', { name: /^Idle \d+$/ }).innerText();
    check(Number(idle.replace(/\D/g, '')) >= 5, `filter chips count the projects, the one outside the root too (${idle})`);
    check(await page.locator('.app-unlisted').count() === 0, 'nothing is said to be hidden');
    // Two projects with one name (acts, under two roots) are told apart by their folder.
    const twins = page.getByRole('button', { name: /^Open project acts \(/ });
    const names = await twins.evaluateAll((els) => els.map((e) => e.getAttribute('aria-label')));
    check(names.length === 2 && names.some((n) => n.includes('/aroot/acts')) && names.some((n) => n.includes('/iroot/acts')), `same-named projects say their folder (${names})`);
    check(await twins.first().locator('.app-where').innerText().then((t) => t.includes('/acts')), 'and show it on the card');
    check(await page.getByRole('button', { name: /^Open project demo,/ }).locator('.app-where').innerText() === 'On this computer', 'a project with its own name keeps the plain line');
    // Its files work too: the Files tab lists them, and an upload there is served back.
    {
      const far = path.resolve(process.env.WEB_ROOT, '..', 'outside', 'faraway');
      fs.writeFileSync(path.join(far, 'far-note.txt'), 'far away\n');
      const fp = await ctx.newPage();
      await fp.goto(url);
      await fp.getByRole('button', { name: /^Open project faraway/ }).click();
      await fp.locator('.ui-bottombar').getByRole('button', { name: 'Files' }).click();
      await fp.getByRole('button', { name: /far-note\.txt/ }).waitFor({ timeout: 10000 });
      const got = await fp.evaluate(async (p) => {
        const up = await fetch(`/api/upload?path=${encodeURIComponent(p)}&name=far.png`, { method: 'POST', body: new Blob(['far-bytes']) });
        const j = await up.json();
        const back = await fetch(`/api/file?path=${encodeURIComponent(p)}&file=${encodeURIComponent(j.path)}`);
        return [up.status, back.status, await back.text()];
      }, fs.realpathSync(far));
      check(got[0] === 200 && got[1] === 200 && got[2] === 'far-bytes', `an upload to a project outside the root is saved and served back (${got})`);
      await fp.close();
    }
    for (const t of ['Chat', 'Runs', 'Files', 'Plan']) {
      check(await page.locator('.ui-bottombar').getByRole('button', { name: t }).isVisible(), `bottom tab ${t}`);
    }
    check(await page.locator('.ui-bottombar button').count() === 5, 'five tabs (Chat, Runs, Files, Plan, Board): Home and Settings are in the menu');
    check(await page.locator('#project').count() === 0, 'no project picker in the top bar');
    const tb = await page.locator('.ui-bottombar').boundingBox();
    check(tb.height <= 50 && Math.abs(tb.y + tb.height - page.viewportSize().height) < 1, `a tight tab bar on the bottom edge (${JSON.stringify(tb)})`);
    await shot(page, 'dashboard');
    // At 390x844 (an iPhone's Home Screen app size): the tab bar sits on the bottom edge (no band
    // under it), the shell is pinned to the window rather than sized by 100dvh, and the header is tight.
    await page.setViewportSize({ width: 390, height: 844 });
    await page.waitForTimeout(200);
    const edge = await page.evaluate(() => {
      const probe = document.createElement('div'); probe.style.cssText = 'position:fixed;bottom:0;height:env(safe-area-inset-bottom,0px);top:env(safe-area-inset-top,0px)';
      document.body.append(probe); const st = getComputedStyle(probe); const safe = { bottom: parseFloat(st.height) || 0, top: parseFloat(st.top) || 0 }; probe.remove();
      const app = getComputedStyle(document.querySelector('.ui-app'));
      return { bar: document.querySelector('.ui-bottombar').getBoundingClientRect().bottom, head: document.querySelector('.ui-appbar').getBoundingClientRect().height, vh: innerHeight, safe, pos: app.position, inset: [app.top, app.bottom] };
    });
    check(edge.vh - edge.bar <= edge.safe.bottom + 4, `the tab bar's bottom edge is on the window's bottom (${JSON.stringify(edge)})`);
    check(edge.pos === 'fixed' && edge.inset.join() === '0px,0px', 'the shell is pinned to the window, not sized by 100dvh');
    check(edge.head <= 56 + edge.safe.top, `the header is at most 56 px plus the safe area (${edge.head})`);
    const stripe = await page.locator('.app-card[data-state=idle]').first().evaluate((el) => getComputedStyle(el, '::before').display);
    check(stripe === 'none', 'an idle card has no status stripe to clip against its corner');
    const pill = await page.locator('.app-card-activity').first().evaluate((el) => getComputedStyle(el).borderLeftWidth);
    check(pill === '0px', `"Nothing running" is plain text, no clipped border at its left (${pill})`);
    await shot(page, 'home-390-light');
    await page.emulateMedia({ colorScheme: 'dark' });
    await page.waitForTimeout(200);
    await shot(page, 'home-390-dark');
    await page.emulateMedia({ colorScheme: 'light' });
    await page.setViewportSize(devices['iPhone 13'].viewport);
    // The menu: by a swipe in from the left edge, and by the button; Home, projects, Settings.
    const menu = page.locator('#nav');
    await page.evaluate(() => {
      const at = (x) => new Touch({ identifier: 1, target: document.body, clientX: x, clientY: 300 });
      dispatchEvent(new TouchEvent('touchstart', { touches: [at(4)], changedTouches: [at(4)] }));
      dispatchEvent(new TouchEvent('touchend', { touches: [], changedTouches: [at(160)] }));
    });
    await menu.waitFor();
    check(await menu.locator('.app-navproject', { hasText: /^demo$/ }).isVisible() && await menu.locator('.app-navtop', { hasText: 'Settings' }).isVisible(), 'a swipe from the left edge opens the menu');
    await shot(page, 'menu');
    await page.evaluate(() => {
      const at = (x) => new Touch({ identifier: 1, target: document.body, clientX: x, clientY: 300 });
      dispatchEvent(new TouchEvent('touchstart', { touches: [at(200)], changedTouches: [at(200)] }));
      dispatchEvent(new TouchEvent('touchend', { touches: [], changedTouches: [at(40)] }));
    });
    await menu.waitFor({ state: 'hidden' });
    const openMenu = async () => {
      await page.evaluate(() => document.activeElement && document.activeElement.blur());
      if (await menu.isHidden()) await page.locator('#nav-open').click();
      await menu.waitFor();
    };
    const openProject = async (name) => { await openMenu(); await menu.locator('.app-navproject', { hasText: new RegExp(`^${name}$`) }).click(); };
    const navChat = (name) => menu.locator('.app-navchat', { hasText: new RegExp(`^${name}$`) });
    const crumbs = page.locator('#crumbs');
    // The bars are solid, and the scrolling area sits between them, never under them.
    const bars = await page.evaluate(() => {
      const r = (s) => document.querySelector(s).getBoundingClientRect();
      const alpha = (s) => { const c = getComputedStyle(document.querySelector(s)).backgroundColor; const m = c.match(/rgba?\(([^)]+)\)/); const p = m ? m[1].split(',') : []; return p.length === 4 ? Number(p[3]) : 1; };
      return { top: r('.ui-appbar').bottom, main: r('.ui-body').top, mainEnd: r('.ui-body').bottom, bottom: r('.ui-bottombar').top, a1: alpha('.ui-appbar'), a2: alpha('.ui-bottombar') };
    });
    check(bars.main >= bars.top - 1 && bars.mainEnd <= bars.bottom + 1 && bars.a1 === 1 && bars.a2 === 1, `solid bars, content between them (${JSON.stringify(bars)})`);
    check(await page.locator('meta[name=apple-mobile-web-app-status-bar-style]').getAttribute('content') === 'default', 'the status bar style is default: iOS gives it its own area, no scroll-edge blur');
    // The status bar tint is the page's own background (iOS 26 takes it from there; older ones from theme-color).
    const themeMatches = () => page.evaluate(() => {
      const hex = (c) => '#' + c.match(/\d+/g).slice(0, 3).map((x) => Number(x).toString(16).padStart(2, '0')).join('').toUpperCase();
      const bg = hex(getComputedStyle(document.body).backgroundColor);
      const metas = [...document.querySelectorAll('meta[name=theme-color]')].map((m) => m.content.toUpperCase());
      return { ok: metas.length > 0 && metas.every((m) => m === bg), bg, metas };
    });
    const tl = await themeMatches();
    check(tl.ok, `theme-color is the page background in light (${JSON.stringify(tl)})`);

    // Open the project: the chat, empty, with the message box.
    await demo.click();
    const box = page.getByRole('textbox', { name: 'Message' });
    await box.waitFor();
    await page.getByText('Ask about demo').waitFor();
    check((await crumbs.innerText()).includes('demo'), 'the top bar says where you are');
    await shot(page, 'chat-empty');

    // The box grows to four lines, then scrolls inside itself; typing hides the tab bar.
    await box.focus();
    check(!(await page.locator('.ui-bottombar').isVisible()), 'the tab bar steps aside while typing');
    const hOf = () => box.evaluate((el) => el.getBoundingClientRect().height);
    const one = await hOf();
    await box.fill('a');
    await box.press('Shift+Enter'); await box.type('b');
    await box.press('Shift+Enter'); await box.type('c');
    await box.press('Shift+Enter'); await box.type('d');
    const four = await hOf();
    check(four > one * 2, `four lines grow the box (${one} -> ${four})`);
    await box.press('Shift+Enter'); await box.type('e');
    await box.press('Shift+Enter'); await box.type('f');
    const six = await hOf();
    check(Math.abs(six - four) < 2 && await box.evaluate((el) => el.scrollHeight > el.clientHeight), `six lines scroll inside the box (${four} -> ${six})`);
    await shot(page, 'composer-six-lines');
    await box.fill('');
    await box.press('Shift+Enter'); await box.press('Backspace');
    check(await hOf() < four, 'the box shrinks back');
    await box.blur();
    await page.locator('.ui-bottombar').waitFor();
    check(await page.locator('.ui-bottombar').isVisible(), 'the tab bar is back when typing stops');

    // Enter sends; the reply streams in.
    await box.fill('hello');
    await enter(box);
    const log = page.getByRole('log', { name: 'Conversation' });
    await log.getByText('echo hello').waitFor({ timeout: 20000 });
    await page.getByText('Ready', { exact: true }).waitFor();
    check(await log.getByText('hello', { exact: true }).count() === 1, 'my message shows once');
    check(await page.getByText(/this session/).isVisible(), 'the status line shows the session cost');
    await shot(page, 'chat-reply');

    // Shift+Enter adds a line instead of sending.
    await box.fill('two');
    await box.press('Shift+Enter');
    await box.type('lines');
    check((await box.inputValue()) === 'two\nlines', 'Shift+Enter adds a line');
    await box.fill('');

    // A tool call shows as one collapsed line inside the turn's activity group, which is open
    // while the turn runs; a message typed meanwhile is queued.
    await box.fill('slow');
    await enter(box);
    const tool = log.locator('details.app-tool');
    await tool.waitFor();
    const group = log.locator('details.app-activity').last();
    const liveGroup = await group.evaluate((d) => ({ open: d.open, status: d.dataset.status, h: d.querySelector('.app-actbody').getBoundingClientRect().height,
      max: parseFloat(d.querySelector('.app-actbody').style.maxHeight), log: document.querySelector('#transcript').clientHeight }));
    check(liveGroup.open && liveGroup.status === 'running', `the activity group is open and running while the turn runs (${JSON.stringify(liveGroup)})`);
    check(Math.abs(liveGroup.max - Math.max(160, Math.round(liveGroup.log * 0.5))) <= 1, `the running group takes half the conversation's height (${JSON.stringify(liveGroup)})`);
    check(!(await tool.evaluate((d) => d.open)), 'the tool call starts collapsed');
    check((await tool.locator('summary').innerText()).includes('Bash'), 'the tool line names the tool');
    await page.getByRole('button', { name: 'Stop' }).waitFor();
    await box.fill('more');
    await enter(box);
    await page.getByText('Queued – read at the next step').waitFor();
    await shot(page, 'chat-working');
    await log.getByText('handled slow and more').waitFor({ timeout: 20000 });
    await page.getByText('Ready', { exact: true }).waitFor();
    // Done: the group folds to one row that says what was done; the answer stays outside it.
    const actRow = await group.evaluate((d) => ({ open: d.open, status: d.dataset.status, words: d.querySelector('.app-actwords').textContent,
      h: d.querySelector('summary').getBoundingClientRect().height, answerInside: !!d.querySelector('.app-msg') }));
    check(!actRow.open && actRow.status === 'ok' && actRow.words === 'Ran 1 command', `the finished turn is one row (${JSON.stringify(actRow)})`);
    check(actRow.h >= 44 && actRow.h <= 56, `the row is one easy tap target (${actRow.h}px)`);
    check(!actRow.answerInside && await log.locator('.app-msg.assistant', { hasText: 'handled slow and more' }).isVisible(), 'the answer stays outside the group');
    await shot(page, 'chat-tool-done');
    // Opened, the card shows the exact command and the whole output in a box that scrolls itself.
    await group.locator('summary').first().click();
    await tool.locator('summary').click();
    check((await tool.locator('.app-tool-in').innerText()) === 'sleep 1 && seq 1 200', 'the exact command is shown');
    check(await tool.getByRole('button', { name: 'Show all' }).count() === 0, 'no Show all: the output scrolls and Copy takes it all');
    const out = tool.locator('.app-tool-out');
    check((await out.innerText()).includes('line 200'), 'the whole output is there');
    const box2 = await out.evaluate((el) => ({ sh: el.scrollHeight, ch: el.clientHeight, vh: innerHeight }));
    check(box2.sh > box2.ch && box2.ch <= box2.vh * 0.5 + 1, `long output scrolls inside the card (${JSON.stringify(box2)})`);
    const scrolled = await out.evaluate((el) => { el.scrollTop = 400; return el.scrollTop; });
    check(scrolled > 0, 'the output box scrolls');
    await shot(page, 'chat-tool-open');
    // Copy takes the full text, not the part the box shows: input, output, and both.
    const full = Array.from({ length: 200 }, (_, i) => `line ${i + 1}`).join('\n');
    await tool.getByRole('button', { name: 'Copy the Bash input', exact: true }).click();
    check(await clipboard() === 'sleep 1 && seq 1 200', 'Copy input copies the command');
    await tool.getByRole('button', { name: 'Copy the Bash output', exact: true }).click();
    const copied = await clipboard();
    check(copied.trim() === full, `Copy output copies all 200 lines (${copied.split('\n').length} lines)`);
    await tool.getByRole('button', { name: 'Copy the Bash input and output' }).click();
    check((await clipboard()).startsWith('sleep 1 && seq 1 200\n\nline 1\n') && (await clipboard()).includes('line 200'), 'Copy both copies the command and all of the output');
    await tool.locator('summary').click();
    await group.locator('summary').first().click();

    // The server restarts on the same address: the page reconnects and goes on.
    await stop();
    await page.getByText('Reconnecting…').waitFor();
    await shot(page, 'reconnecting');
    await start(port);
    await page.locator('#link:empty').waitFor({ state: 'attached', timeout: 20000 });
    await box.fill('again');
    await enter(box);
    await log.getByText('echo again').waitFor({ timeout: 20000 });
    check(await log.getByText('echo hello').count() === 1, 'nothing was replayed twice after the restart');
    await shot(page, 'after-restart');

    // A reload comes back to the same project and conversation.
    await page.reload();
    await log.getByText('echo again').waitFor({ timeout: 20000 });
    check(await log.getByText('echo hello').count() === 1, 'the reload shows the conversation once');

    // Leave the project while the first file of a batch is still uploading.
    const uploads = [];
    let releaseUpload;
    const paused = new Promise((resolve) => { releaseUpload = resolve; });
    await page.route('**/api/upload?*', async (route) => {
      const params = new URL(route.request().url()).searchParams;
      if (params.has('discard')) return route.continue();
      uploads.push(params.get('name'));
      await paused;
      await route.continue();
    });
    const uploading = page.waitForRequest('**/api/upload?*');
    await page.evaluate(() => {
      window.batch = attachFiles(['first.txt', 'second.txt'].map((name) => new File(['private'], name)));
    });
    await uploading;
    await openProject('other');
    await page.getByText('Ask about other').waitFor();
    releaseUpload();
    await page.evaluate(() => window.batch);
    await page.unroute('**/api/upload?*');
    check(uploads.join() === 'first.txt', 'leaving the chat stops the rest of the upload batch');
    check(await page.locator('.app-chip').count() === 0, 'the new project has no attachment from the old one');

    // Coming back shows the conversation again.
    await openProject('demo');
    await log.getByText('echo again').waitFor({ timeout: 20000 });
    check(await log.getByText('echo hello').count() === 1, 'switching back shows the conversation once');

    const tab = async (t) => { await page.evaluate(() => document.activeElement && document.activeElement.blur()); await page.locator('.ui-bottombar').getByRole('button', { name: t }).click(); };
    const D = process.env.PRISM_TEST_DIR;

    // Markdown: headings, lists, code with Copy, tables and links are drawn, never raw.
    const md = ['# Plan', 'Some **bold** and *soft* words with `code` and a [link](https://example.com).', '',
      '- first item', '- second item', '  1. nested one', '', '```rust', 'fn main() {}', '```', '',
      '| Name | Cost |', '|---|---:|', '| haiku | $1 |', '| opus | $5 |', '', '> a quote', '',
      'Not a tag: <script>alert(1)</script>'].join('\n');
    fs.writeFileSync(`${D}/say.md`, JSON.stringify(md).slice(1, -1));
    await box.fill('md');
    await enter(box);
    const ans = log.locator('.app-msg.assistant.md').last();
    await ans.locator('h3', { hasText: 'Plan' }).waitFor({ timeout: 20000 });
    check(await ans.locator('strong', { hasText: 'bold' }).count() === 1, 'bold is drawn');
    check(await ans.locator('ul > li').first().innerText() === 'first item', 'a list is drawn');
    check(await ans.locator('ol li', { hasText: 'nested one' }).count() === 1, 'a nested list is drawn');
    check(await ans.locator('table td', { hasText: 'opus' }).count() === 1, 'a table is drawn');
    check(await ans.locator('a[href="https://example.com"][target=_blank]').count() === 1, 'a link opens in a new tab');
    check(await ans.locator('script').count() === 0 && (await ans.innerText()).includes('<script>'), 'HTML from the model stays text');
    check(!(await ans.innerText()).includes('**'), 'no raw markdown marks');
    await ans.getByRole('button', { name: 'Copy rust' }).click();
    await page.locator('.ui-toast', { hasText: /Copied|copy/ }).first().waitFor();
    await shot(page, 'chat-markdown');

    // Model and effort: the chip shows the real model; the sheet changes it for the next message.
    const chip = page.locator('#model-chip');
    await chip.waitFor();
    const chipText = await chip.innerText();
    check(/^Auto\s+Default/.test(chipText.trim()), `the chip says Auto (${chipText.trim()})`);
    check(await log.locator('.app-model-tag', { hasText: 'Haiku 5.5' }).count() > 0, 'a reply says which model answered');
    await chip.click();
    const msheet = page.getByRole('dialog', { name: 'Model and effort' });
    await msheet.waitFor();
    check(await msheet.getByRole('menuitemradio', { name: 'Auto', exact: true }).isVisible(), 'Auto comes first, on its own');
    await shot(page, 'model-sheet');
    const harness = msheet.getByLabel('Harness', { exact: true });
    await harness.selectOption('pi');
    await msheet.getByText('swift', { exact: true }).waitFor();
    check(!/hidden|Sonnet/.test(await msheet.innerText()), 'only allowed models from pi');
    // A list that cannot be had is said so with its reason; it never reads as a list of only Auto.
    fs.writeFileSync(path.join(path.dirname(process.env.PRISM_PI_BIN), "pi-list-fails"), '');
    await msheet.getByRole('button', { name: 'Refresh' }).click();
    const failed = msheet.locator('[data-listing=error]');
    await failed.waitFor();
    const failWords = await failed.innerText();
    check(/models could not be listed/.test(failWords) && /model cache is locked/.test(failWords), `a failed listing says why (${failWords})`);
    fs.unlinkSync(path.join(path.dirname(process.env.PRISM_PI_BIN), "pi-list-fails"));
    await msheet.getByRole('button', { name: 'Refresh' }).click();
    await failed.waitFor({ state: 'detached' });
    check(await msheet.getByText('swift', { exact: true }).count() === 1, 'the note is gone once the list comes');
    await msheet.getByLabel('Harness', { exact: true }).selectOption('claude');
    // The harness is chosen above the list, so its rows do not repeat it (" · Claude").
    await msheet.getByRole('menuitemradio', { name: /Haiku 5\.5/ }).waitFor();
    const rows = (await msheet.getByRole('menu', { name: 'Model' }).getByRole('menuitemradio').allInnerTexts()).map((t) => t.replace('✓', '').trim());
    check(rows.length > 0 && rows.every((t) => !/ · (Claude|pi)$/.test(t)), `the model rows do not repeat the harness (${rows})`);
    // Every Claude family offers every level Claude Code takes (`settings::Levels`), Haiku too.
    await msheet.getByRole('menuitemradio', { name: /Haiku 5\.5/ }).click();
    const effortsOf = async () => (await msheet.getByRole('menu', { name: 'Effort' }).getByRole('menuitemradio').allInnerTexts())
      .map((t) => t.replace('✓', '').split('\n').map((l) => l.trim()).filter(Boolean)[0]);
    const haikuLevels = await effortsOf();
    check(JSON.stringify(haikuLevels) === JSON.stringify(['Default', 'Low', 'Medium', 'High', 'Extra high', 'Maximum']),
      `Haiku offers Claude Code's five levels (${haikuLevels})`);
    const sonnet = msheet.getByRole('menuitemradio', { name: /Sonnet 5\.5/ });
    check(await sonnet.count() === 1, 'the families are listed by their real names');
    await sonnet.click();
    await msheet.getByRole('menuitemradio', { name: 'High', exact: true }).click();
    await msheet.getByRole('button', { name: 'Done' }).click();
    check(/^Sonnet 5\.5\s+Claude · High/.test((await chip.innerText()).trim()), 'the chip shows the new choice by its real name');
    // A model whose name already names its harness does not repeat it (chip, answer tag, sizes);
    // one reached through another harness keeps it.
    const repeats = await page.evaluate(() => {
      const c = models.choices;
      const m = c.models.find((x) => x.harness === 'claude' && /Sonnet 5\.5/.test(x.name || x.label));
      const keep = m.name;
      m.name = 'Claude Sonnet 5.5';
      chip();
      window.__keepName = keep;
      const out = { chip: document.querySelector('#model-chip').innerText.trim(), tag: routed('Claude Haiku 5.5', 'claude'), sizes: pickWords(m),
        opencode: routed('opencode/deepseek-v4.1-flash-free', 'opencode'), viaOpenCode: routed('Claude Haiku 5.5', 'opencode') };
      return out;
    });
    await shot(page, 'model-chip-no-repeat');
    await page.evaluate(() => { const m = models.choices.models.find((x) => x.name === 'Claude Sonnet 5.5'); m.name = window.__keepName; chip(); });
    check(/^Claude Sonnet 5\.5\s+High/.test(repeats.chip) && !/Claude\s+Claude|· Claude/.test(repeats.chip), `the chip does not repeat Claude (${repeats.chip})`);
    check(repeats.tag === 'Claude Haiku 5.5' && repeats.sizes === 'Claude Sonnet 5.5', `the answer tag and sizes do not repeat Claude (${repeats.tag} / ${repeats.sizes})`);
    check(repeats.opencode === 'opencode/deepseek-v4.1-flash-free · OpenCode' && repeats.viaOpenCode === 'Claude Haiku 5.5 · OpenCode', 'the harness stays where it says how the model is reached');
    await shot(page, 'model-chip-changed');
    // The model, harness and effort together can be longer than the available space.
    const phone = page.viewportSize();
    await page.setViewportSize({ width: 320, height: phone.height });
    const narrow = await composerBounds(page);
    check(narrow.visible && narrow.plus && narrow.chip && narrow.mode && narrow.send && narrow.size >= 32
      && narrow.modeFits && narrow.modelWidth > 0, `all four controls fit a narrow phone (${JSON.stringify(narrow)})`);
    await box.fill('after');
    await page.locator('#send').click({ trial: true });
    await page.setViewportSize(phone);
    await enter(box);
    await log.getByText('echo after').waitFor({ timeout: 20000 });
    const starts = Number(fs.readFileSync(`${D}/starts`, 'utf8'));
    const argv = fs.readFileSync(`${D}/argv.${starts}`, 'utf8').split('\0');
    check(argv[argv.indexOf('--effort') + 1] === 'high', 'the next message ran with the chosen effort');
    check(argv.includes('--resume'), 'the session went on with the same conversation');
    check(/sonnet/.test(argv[argv.indexOf('--model') + 1]), 'the next message ran on the chosen model');
    await log.locator('.app-model-tag', { hasText: 'Sonnet 5.5' }).waitFor();

    // The command popup: / lists the commands by group; typing filters; Enter runs /help.
    await box.fill('/');
    const pop = page.getByRole('listbox', { name: 'Commands' });
    await pop.waitFor();
    check(await pop.getByText('Topic', { exact: true }).isVisible(), 'the commands are grouped');
    await shot(page, 'slash-popup');
    await box.fill('/hel');
    await page.waitForFunction(() => document.querySelectorAll('#slash [role=option]').length < 5);
    check((await pop.getByRole('option').first().innerText()).startsWith('/help'), 'typing filters the commands, best first');
    await enter(box);
    await log.locator('.app-note.prism', { hasText: '/topic:new' }).waitFor({ timeout: 20000 });
    check(!(await pop.isVisible()), 'the popup closes');
    await shot(page, 'slash-help');

    // Topics: a new topic from the menu, then back to the first one.
    await page.getByRole('button', { name: 'Chat actions' }).click();
    await page.locator('#chat-actions').getByRole('button', { name: 'Topics' }).click();
    const tsheet = page.getByRole('dialog', { name: 'Topics' });
    await tsheet.waitFor();
    await tsheet.getByLabel('Name of the new topic').fill('gear');
    await shot(page, 'topic-sheet');
    await tsheet.getByRole('button', { name: 'Start new topic' }).click();
    await crumbs.getByText(/· gear/).waitFor({ timeout: 20000 });
    await shot(page, 'topic-new');
    await openMenu();
    await menu.getByRole('button', { name: 'Unfold hello' }).click();
    await menu.locator('.app-navtopic', { hasText: /^hello$/ }).waitFor();
    // The tree: New chat and the project's chats share one indent; topics sit one step further in.
    const indent = () => menu.evaluate((m) => {
      // Where a row's content starts: its icon or status dot, else its words.
      const x = (q) => [...m.querySelectorAll(q)].filter((e) => e.offsetParent).map((e) => Math.round((e.firstElementChild || e).getBoundingClientRect().left));
      return { fresh: x('.app-navkids > .app-navrow > .app-navnew'), chats: x('.app-navchat'), topics: x('.app-navtopic'), words: x('.app-navchat .lbl'), topicWords: x('.app-navtopic .lbl') };
    });
    const ind = await indent();
    check(ind.chats.length > 0 && ind.chats.every((v) => v === ind.fresh[0]) && ind.fresh.every((v) => v === ind.fresh[0]), `New chat and the chats line up (${JSON.stringify(ind)})`);
    check(ind.topics.length >= 2 && ind.topicWords.every((v) => v > Math.max(...ind.words) + 8), `topics sit one step further in (${JSON.stringify(ind)})`);
    await shot(page, 'menu-tree-indent');
    await menu.locator('.app-navtopic', { hasText: /^hello$/ }).click();
    await crumbs.getByText(/· hello/).waitFor({ timeout: 20000 });

    // Chats: a new chat, the list, back to the first, and a delete that asks first.
    await openMenu();
    await menu.locator('.app-navnew', { hasText: 'New chat' }).first().click();
    await page.getByText('Ask about demo').waitFor();
    check((await crumbs.innerText()).includes('New chat'), 'a new chat is empty');
    const side = page.locator('#side');
    await page.locator('#side-open').click();
    await side.waitFor();
    check(await side.getByText("Claude hasn't changed any files in this chat yet.").isVisible() && await side.getByText('No files shared in this chat yet. Use + in the message box to attach one.').isVisible(), 'the chat panel says in plain words when a list is empty');
    await shot(page, 'side-empty');
    await page.locator('#side-scrim').click({ position: { x: 20, y: 400 } });
    await side.waitFor({ state: 'hidden' });
    check(true, 'a tap outside closes the chat panel');
    await openMenu();
    const ind2 = await indent();
    check(ind2.chats.length >= 1 && ind2.chats.every((v) => v === ind2.fresh[0]), `chats with and without topics line up with New chat (${JSON.stringify(ind2)})`);
    await page.locator('#nav-scrim').click({ position: { x: 370, y: 400 } });
    await menu.waitFor({ state: 'hidden' });
    await box.fill('second');
    await enter(box);
    await log.getByText('echo second').waitFor({ timeout: 20000 });
    await page.getByText('Ready', { exact: true }).waitFor({ timeout: 20000 });
    // The menu's chat list is refreshed when a turn ends: the chat shows without the menu reopening.
    await page.waitForFunction(() => [...nav.chats.values()].some((l) => l.some((c) => c.title === 'second')), null, { timeout: 5000 })
      .then(() => check(true, 'a chat that just got its first message is in the menu list at once'),
        () => check(false, 'a chat that just got its first message is in the menu list at once'));
    // A small turn cost reads as core prints it, never "$0.00".
    const usds = await page.evaluate(() => [0.002, 0.0020441, 0.00001, 0, 0.01, 1.236].map(usd));
    check(usds.join(' ') === '$0.0020 $0.0020 <$0.0001 $0.00 $0.01 $1.24', 'cost formats like core text::usd: ' + usds.join(' '));
    // The actions of a message: a right-click opens one menu; Edit an earlier message and
    // delete the later ones, so only the edited path stays.
    for (const w of ['alpha', 'beta']) {
      await box.fill(w); await enter(box);
      await log.getByText('echo ' + w).waitFor({ timeout: 20000 });
      await page.getByText('Ready', { exact: true }).waitFor({ timeout: 20000 });
    }
    const mine = log.locator('.app-msg.user:not(.command)');
    await mine.nth(1).click({ button: 'right' });
    const acts = page.getByRole('menu', { name: 'Message actions' });
    await acts.waitFor();
    const items = await acts.getByRole('menuitem').evaluateAll((els) => els.map((e) => e.querySelector('.app-choice-main > span').textContent));
    check(items.join('|') === 'Copy|Select text|Keep as a rule|Edit|Resend|Branch from here|Summarize and fork|Summarize and clear|Hand off', 'your message offers its actions: ' + items.join(', '));
    await shot(page, 'message-actions');
    await acts.getByRole('menuitem', { name: /^Edit/ }).click();
    check((await box.inputValue()) === 'alpha', 'Edit puts the words in the box');
    await box.fill('gamma'); await enter(box);
    const later = log.locator('.app-ask').last();
    await later.getByRole('button', { name: 'Delete the later ones' }).click();
    // The fake has no message ids, so the session starts fresh, told where the earlier messages are.
    await log.locator('.app-msg.assistant', { hasText: /Earlier in this conversation[\s\S]*\[New message\]\s*gamma/ }).waitFor({ timeout: 20000 });
    await page.getByText('Ready', { exact: true }).waitFor({ timeout: 20000 });
    const left = await mine.evaluateAll((els) => els.map((e) => e.dataset.text));
    check(left.join('|') === 'second|gamma' && await log.getByText('echo beta').count() === 0, 'only the edited path stays: ' + left.join(', '));
    // The second chat goes on working while the person looks at the first one.
    await box.fill('slow');
    await enter(box);
    await log.locator('details.app-tool').waitFor({ timeout: 20000 });
    check((await crumbs.innerText()).includes('second'), 'the top bar names the chat');
    await openMenu();
    await navChat('second').waitFor();
    // The list is already there (kept from the last turn's end); the menu's own refresh turns it yellow.
    await menu.locator('.app-navchat[data-status=running]', { hasText: /^second$/ }).waitFor({ timeout: 5000 }).catch(() => {});
    check(await menu.locator('.app-navchat[data-status=running]', { hasText: /^second$/ }).count() === 1, 'a chat that is answering is yellow');
    check(await navChat('hello').count() === 1, 'the first chat is listed');
    await shot(page, 'chats-list');
    await navChat('hello').click();
    await log.getByText('echo hello').waitFor({ timeout: 20000 });
    check(await log.getByText('echo second').count() === 0, 'switching shows the other chat');
    await shot(page, 'chat-switched-back');
    // Back in the second chat, its answer finished while it was not on screen.
    await openMenu();
    await navChat('second').click();
    await log.getByText('handled slow', { exact: false }).waitFor({ timeout: 30000 });
    await openMenu();
    await navChat('hello').click();
    await log.getByText('echo hello').waitFor({ timeout: 20000 });
    // @ points to a topic of another chat: a chip, and the message names where to read it.
    await box.fill('@sec');
    const tpop = page.getByRole('listbox', { name: 'Topics' });
    await tpop.getByRole('option', { name: /@second/ }).waitFor();
    await shot(page, 'at-popup');
    await tpop.getByRole('option', { name: /@second/ }).click();
    await page.locator('#refs .app-ref', { hasText: '@second' }).waitFor();
    check((await box.inputValue()).trim() === '', 'the @ word becomes a chip');
    await box.fill('look at it');
    await shot(page, 'at-chip');
    await enter(box);
    await log.locator('.app-msg.user .app-ref', { hasText: '@second' }).waitFor();
    await log.getByText(/\.prism\/chats\/.+\/topics\/.+\.md/).first().waitFor({ timeout: 20000 });
    check(await page.locator('#refs .app-ref').count() === 0, 'the chip goes with that message only');
    const sent = await log.locator('.app-msg', { hasText: 'points you to the topic second' }).last().innerText();
    check(sent.includes('look at it') && /topics\/t\d+\.md/.test(sent) && !sent.includes('echo second'), `a pointer, not the other chat's text (${sent})`);
    await openMenu();
    await navChat('second').click();
    // The actions are built for the chat on screen: wait until it is the second one.
    await log.getByText('handled slow', { exact: false }).waitFor({ timeout: 30000 });
    await page.getByRole('button', { name: 'Chat actions' }).click();
    await page.locator('#chat-actions').getByRole('button', { name: 'Delete this chat' }).click();
    const conf = page.getByRole('dialog', { name: 'Delete this chat?' });
    await conf.waitFor();
    await shot(page, 'chat-delete-confirm');
    await conf.getByRole('button', { name: 'Delete' }).click();
    await page.locator('.ui-toast', { hasText: 'Chat deleted' }).waitFor();
    await openMenu();
    await navChat('hello').waitFor();
    check(await navChat('second').count() === 0, 'the deleted chat is gone');
    await page.keyboard.press('Escape');
    await menu.waitFor({ state: 'hidden' });

    // Runs: a run in `build` goes through (the fake agent makes the file the check looks for).
    const nextShot = () => Number(fs.existsSync(`${D}/oneshot`) ? fs.readFileSync(`${D}/oneshot`, 'utf8') : 0) + 1;
    await openProject('build');
    await tab('Runs');
    await page.getByText('Nothing has run yet').waitFor();
    check(await page.getByText('Check: test -f built').count() === 0, 'the check is not shown until asked for');
    await shot(page, 'runs-empty');
    let k = nextShot();
    fs.writeFileSync(`${D}/hook.${k}`, 'touch built');
    fs.writeFileSync(`${D}/reply.${k}`, 'SIGNAL: done made it');
    const ask = page.getByRole('textbox', { name: 'What the run should do' });
    await ask.fill('make the file');
    await page.getByRole('button', { name: 'Start' }).click();
    await page.getByText('Done: the check passed.', { exact: false }).waitFor({ timeout: 30000 });
    await page.getByText(/Total \$/).waitFor();
    await shot(page, 'runs-done');
    const row = page.locator('details.app-run').first();
    check(!(await row.evaluate((d) => d.open)), 'a finished call starts closed');
    await row.locator(':scope > summary').click();
    await row.getByText('It answered without using a tool.').waitFor();
    check(!(await row.locator('details.app-raw').evaluate((d) => d.open)), 'the raw record is behind a closed Details');
    await row.locator('details.app-raw summary').click();
    await row.locator('pre').waitFor();
    await shot(page, 'runs-details');

    // An existing test the request needs changed: the review says it follows, the run ends done,
    // and the page lists the changed test first.
    const buildDir = path.join(ROOT, 'build');
    fs.mkdirSync(`${buildDir}/tests`, { recursive: true });
    fs.writeFileSync(`${buildDir}/tests/old.test.js`, 'expect(price()).toBe(10)\n');
    k = nextShot();
    fs.writeFileSync(`${D}/hook.${k}`, `echo 'expect(price()).toBe(12)' > tests/old.test.js`);
    fs.writeFileSync(`${D}/reply.${k + 1}`, 'TESTS: expected\\nSIGNAL: done');
    await ask.fill('make the price 12');
    await page.getByRole('button', { name: 'Start' }).click();
    await page.getByText('Existing tests changed', { exact: false }).waitFor({ timeout: 30000 });
    const doneText = await page.locator('.app-result').innerText();
    check(doneText.includes('tests/old.test.js') && doneText.includes('Done: the check passed.'), `a followed test change ends done and lists the file (${doneText})`);
    check(doneText.indexOf('tests/old.test.js') < doneText.indexOf('Done: the check passed.'), 'the changed test is listed first');
    check(await page.getByRole('group', { name: 'A run needs you' }).count() === 0, 'no stop for a change the request needed');
    await shot(page, 'runs-tests-changed');

    // A run that edited no file is not done, whatever the agent said: it steps up once, then says
    // so with the agent's last reply (exit code 4).
    {
      const genv = { ...process.env, GIT_AUTHOR_NAME: 't', GIT_AUTHOR_EMAIL: 't@example.com', GIT_COMMITTER_NAME: 't', GIT_COMMITTER_EMAIL: 't@example.com' };
      const { execFileSync: ex } = require('child_process');
      for (const a of [['init', '-q'], ['add', '-A'], ['commit', '-q', '-m', 'seed']]) ex('git', a, { cwd: buildDir, env: genv, stdio: 'pipe' });
    }
    k = nextShot();
    for (const n of [k, k + 1]) fs.writeFileSync(`${D}/reply.${n}`, 'Which bar do you mean?\\nSIGNAL: done');
    // The person has an edit and a new file nobody committed: the run does not start; the red
    // card names the files and offers to commit them first (or Cancel).
    {
      const { execFileSync: ex } = require('child_process');
      fs.writeFileSync(`${buildDir}/built`, 'my own edit\n');
      fs.writeFileSync(`${buildDir}/notes.txt`, 'my notes\n');
      await ask.fill('make the bar smaller');
      await page.getByRole('button', { name: 'Start' }).click();
      const card = page.getByRole('group', { name: 'Commit your changes first' });
      await card.waitFor({ timeout: 20000 });
      check(await card.evaluate((c) => c.dataset.status) === 'needsYou' && await card.getByText('Commit first', { exact: true }).isVisible(), 'the refusal is a red needs-you card named Commit first');
      check(await card.getByText('The run did not start').isVisible(), 'the card says the run did not start');
      const listed = await card.locator('li').allInnerTexts();
      check(JSON.stringify(listed) === JSON.stringify(['built', 'notes.txt']), `the card lists exactly the uncommitted files (${listed})`);
      check(await card.getByRole('textbox', { name: 'Commit message' }).inputValue() === 'Changes to 2 files: built, notes.txt', 'a commit message naming the files is offered');
      check(await card.getByRole('button', { name: 'Commit and run' }).isEnabled(), 'Commit and run is enabled at once');
      await shot(page, 'runs-commit-first');
      await card.getByRole('button', { name: 'Cancel' }).click();
      await card.waitFor({ state: 'detached' });
      check(nextShot() === k, 'Cancel starts nothing');
      check(fs.readFileSync(`${buildDir}/built`, 'utf8') === 'my own edit\n' && ex('git', ['status', '--porcelain'], { cwd: buildDir }).toString().includes('notes.txt'), 'Cancel leaves the files as they are');
      await page.getByRole('button', { name: 'Start' }).click();
      await card.waitFor({ timeout: 20000 });
      const box = card.getByRole('textbox', { name: 'Commit message' });
      await box.fill('');
      check(await card.getByRole('button', { name: 'Commit and run' }).isDisabled(), 'a commit needs a message');
      await box.fill('My notes before the run');
      await enter(box);
      await card.waitFor({ state: 'detached', timeout: 20000 });
      const log = ex('git', ['log', '-1', '--format=%s', '--name-only'], { cwd: buildDir }).toString().trim().split('\n').filter(Boolean);
      check(JSON.stringify(log) === JSON.stringify(['My notes before the run', 'built', 'notes.txt']), `Commit and run makes one commit of exactly those files (${log})`);
    }
    await page.getByText('Nothing changed: the agent edited no file', { exact: false }).waitFor({ timeout: 40000 });
    const nothing = page.locator('.app-result');
    check(/Nothing changed/.test(await nothing.locator('.ui-status').innerText()) && !/Done/.test(await nothing.innerText()), 'a run that changed no file says Nothing changed, not Done');
    await nothing.locator('details.app-raw summary').click();
    check((await nothing.locator('pre').innerText()).includes('Which bar do you mean?'), "the agent's last reply is shown");
    check(Number(fs.readFileSync(`${D}/oneshot`, 'utf8')) >= k + 1, 'it stepped up once first');
    await shot(page, 'runs-nothing-changed');

    // A finished run that changed files commits exactly them, so the next run starts at once:
    // no "Commit first" card for Prism's own work.
    {
      const { execFileSync: ex } = require('child_process');
      const g = (...a) => ex('git', a, { cwd: buildDir }).toString().trim();
      const until = async (f, what) => { for (let i = 0; i < 300 && !f(); i++) await page.waitForTimeout(100); check(f(), what); };
      k = nextShot();
      fs.writeFileSync(`${D}/hook.${k}`, 'echo hi > greeting.js; mkdir -p tests; echo t > tests/greeting.test.js');
      fs.writeFileSync(`${D}/reply.${k}`, 'SIGNAL: done made it');
      await ask.fill('Change the greeting');
      await page.getByRole('button', { name: 'Start' }).click();
      await until(() => g('log', '-1', '--format=%s') === 'Prism run: Change the greeting', 'the finished run is one commit of its own');
      check(g('show', '--name-only', '--format=', 'HEAD') === 'greeting.js\ntests/greeting.test.js', 'the commit holds exactly the files the run changed');
      check(g('status', '--porcelain') === '', 'nothing of Prism\'s is left uncommitted');
      await page.getByText('Done: the check passed.', { exact: false }).waitFor({ timeout: 30000 });
      k = nextShot();
      fs.writeFileSync(`${D}/hook.${k}`, 'echo bye > greeting.js');
      fs.writeFileSync(`${D}/reply.${k}`, 'SIGNAL: done made it');
      await ask.fill('Say bye');
      await page.getByRole('button', { name: 'Start' }).click();
      await until(() => g('log', '-1', '--format=%s') === 'Prism run: Say bye', 'the second run starts and commits its own change');
      check(await page.getByRole('group', { name: 'Commit your changes first' }).count() === 0, 'no Commit first card for the run before it');
      await page.getByText('Done: the check passed.', { exact: false }).waitFor({ timeout: 30000 });
      await shot(page, 'runs-second-run');

      // One tap: an uncommitted file, Start, "Commit and run" with the offered message untouched.
      fs.writeFileSync(`${buildDir}/one-tap.txt`, 'mine\n');
      k = nextShot();
      fs.writeFileSync(`${D}/hook.${k}`, 'echo again > greeting.js');
      fs.writeFileSync(`${D}/reply.${k}`, 'SIGNAL: done made it');
      await ask.fill('Say it again');
      await page.getByRole('button', { name: 'Start' }).click();
      const one = page.getByRole('group', { name: 'Commit your changes first' });
      await one.waitFor({ timeout: 20000 });
      check(await one.getByRole('textbox', { name: 'Commit message' }).inputValue() === 'Changes to one-tap.txt', 'the offered message names the file');
      await shot(page, 'runs-commit-and-run');
      await one.getByRole('button', { name: 'Commit and run' }).click();
      await until(() => g('log', '--format=%s').split('\n').includes('Prism run: Say it again'), 'the run started right after the one tap');
      const subjects = g('log', '--format=%s').split('\n');
      check(subjects[subjects.indexOf('Prism run: Say it again') + 1] === 'Changes to one-tap.txt', 'the person\'s file was committed first with the offered message');
      check(g('show', '--name-only', '--format=', subjects.indexOf('Changes to one-tap.txt') === 1 ? 'HEAD~1' : 'HEAD~2') === 'one-tap.txt', 'that commit holds exactly the file');
      await page.getByText('Done: the check passed.', { exact: false }).waitFor({ timeout: 30000 });
    }

    // A run whose check keeps failing stops and asks; the card has the choices of the desktop app.
    await openProject('stuck');
    await tab('Runs');
    await page.getByText('Nothing has run yet').waitFor();
    k = nextShot();
    for (const n of [k, k + 1]) fs.writeFileSync(`${D}/reply.${n}`, 'SIGNAL: changes_needed tried the obvious fix');
    await ask.fill('make it work');
    await enter(ask);
    const need = page.getByRole('group', { name: 'A run needs you' });
    await need.waitFor({ timeout: 40000 });
    check(await need.getByText('Choose next step').isVisible(), 'the needs-you card names the next step');
    check(await need.getByText('Task: make it work').isVisible(), 'the card says which task');
    for (const w of ['Add the missing fact', 'Split it', 'Stop here']) check(await need.getByRole('button', { name: w }).isVisible(), `option ${w}`);
    check(await need.getByRole('button', { name: 'Try Sonnet 5.5 (the medium size)' }).isVisible(), 'the next size names its real model');
    check(await need.getByText(/failed twice on Haiku 5\.5 \(the small size\)/).isVisible(), 'the card names the model that ran');
    await shot(page, 'runs-needs-you');
    await need.getByRole('button', { name: 'Split it' }).click();
    check(await need.getByRole('button', { name: 'Go on' }).isDisabled(), 'Go on waits for the line');
    await shot(page, 'runs-needs-text');
    await need.getByRole('button', { name: 'Cancel' }).click();
    await need.getByRole('button', { name: /Stop here/ }).click();
    await page.getByText('Left as it is. Nothing more runs.', { exact: false }).waitFor({ timeout: 30000 });
    check(await page.getByRole('group', { name: 'A run needs you' }).count() === 0, 'the card is gone once answered');
    await shot(page, 'runs-stopped');

    // ---- Phase 2c: attachments, Files, Changes, notices, and the composer shape.
    const { execFileSync } = require('child_process');
    const demoDir = path.join(ROOT, 'demo');
    const gitEnv = { ...process.env, GIT_AUTHOR_NAME: 't', GIT_AUTHOR_EMAIL: 't@example.com', GIT_COMMITTER_NAME: 't', GIT_COMMITTER_EMAIL: 't@example.com' };
    const git = (...a) => execFileSync('git', a, { cwd: demoDir, env: gitEnv, stdio: 'pipe' }).toString();
    fs.mkdirSync(path.join(demoDir, 'src'), { recursive: true });
    fs.mkdirSync(path.join(demoDir, 'skip'), { recursive: true });
    fs.writeFileSync(path.join(demoDir, '.gitignore'), 'skip/\n');
    fs.writeFileSync(path.join(demoDir, 'skip/hidden.txt'), 'x\n');
    fs.writeFileSync(path.join(demoDir, 'README.md'), '# Demo\n');
    fs.writeFileSync(path.join(demoDir, 'old.txt'), 'old\n');
    fs.writeFileSync(path.join(demoDir, 'data.bin'), Buffer.from([0, 1, 2, 3]));
    fs.writeFileSync(path.join(demoDir, 'src/app.js'), 'const greeting = "hi"; // say hi\nfunction go() { return 42; }\n');
    const PNG = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==', 'base64');
    fs.writeFileSync(path.join(demoDir, 'pic.png'), PNG);
    const longLines = Array.from({ length: 40 }, (_, i) => `line ${i + 1}`);
    fs.writeFileSync(path.join(demoDir, 'long.txt'), longLines.join('\n') + '\n');
    git('init', '-q'); git('add', '-A'); git('commit', '-q', '-m', 'add readme and app');
    fs.writeFileSync(path.join(demoDir, 'src/app.js'), 'const greeting = "hello"; // say hello\nfunction go() { return 42; }\n');
    git('add', '-A'); git('commit', '-q', '-m', 'change greeting');
    fs.writeFileSync(path.join(demoDir, 'README.md'), '# Demo\nmore words\n');
    fs.writeFileSync(path.join(demoDir, 'notes.txt'), 'a\nb\n');
    fs.unlinkSync(path.join(demoDir, 'old.txt'));
    fs.writeFileSync(path.join(demoDir, 'long.txt'), longLines.map((l, i) => (i === 19 ? 'line twenty' : l)).join('\n') + '\n');
    await openProject('demo');
    await page.locator('.ui-bottombar').getByRole('button', { name: 'Chat' }).click();
    await box.waitFor();

    // The composer is one rounded box: the + , the model pill and the round send are inside it.
    const inBox = await composerBounds(page);
    check(inBox.visible && inBox.send && inBox.plus && inBox.chip && inBox.mode, `send, +, model and mode are inside the box (${JSON.stringify(inBox)})`);
    check(inBox.size >= 32 && inBox.size <= 40, `the send button is small and round (${inBox.size})`);
    check(await page.locator('#model-chip').isVisible(), 'the model pill always shows');
    check(await page.locator('#send').isDisabled(), 'send looks disabled when the box is empty');
    await shot(page, 'composer-empty');

    // A notice sits just above the message box, small, and never over the top bar.
    await page.evaluate(() => toast('Copied'));
    const tpos = await page.evaluate(() => {
      const t = document.querySelector('.ui-toast').getBoundingClientRect();
      return { top: t.top, bottom: t.bottom, comp: document.querySelector('.app-composer').getBoundingClientRect().top, bar: document.querySelector('.ui-appbar').getBoundingClientRect().bottom };
    });
    check(tpos.bottom <= tpos.comp && tpos.top > tpos.bar + 100, `a notice sits above the message box (${JSON.stringify(tpos)})`);
    await shot(page, 'notice');
    await page.locator('.ui-toast').waitFor({ state: 'detached', timeout: 4000 });
    check(true, 'the notice goes by itself');

    // Attach a photo with the file input and one by paste; a third is removed again. Every
    // preview made is let go again (once its chip is removed, or its sent picture is drawn).
    await page.evaluate(() => {
      window.__previews = new Set();
      const make = URL.createObjectURL.bind(URL), drop = URL.revokeObjectURL.bind(URL);
      URL.createObjectURL = (b) => { const u = make(b); window.__previews.add(u); return u; };
      URL.revokeObjectURL = (u) => { window.__previews.delete(u); drop(u); };
    });
    await page.locator('#file-input').setInputFiles({ name: 'gone.png', mimeType: 'image/png', buffer: PNG });
    await page.locator('#attached .app-chip[title="gone.png"] img').waitFor();
    await page.getByRole('button', { name: 'Remove gone.png' }).click();
    check(await page.evaluate(() => window.__previews.size) === 0, 'a removed picture lets go of its preview');
    await page.locator('#file-input').setInputFiles({ name: 'shot.png', mimeType: 'image/png', buffer: PNG });
    await page.locator('#attached .app-chip[title="shot.png"]').waitFor();
    await page.locator('#file-input').setInputFiles({ name: 'note.txt', mimeType: 'text/plain', buffer: Buffer.from('some words') });
    await page.locator('#attached .app-chip[title="note.txt"]').waitFor();
    await page.getByRole('button', { name: 'Remove note.txt' }).click();
    check(await page.locator('#attached .app-chip').count() === 1, 'a chip can be removed before sending');
    await page.evaluate((b64) => {
      const bytes = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
      const dt = new DataTransfer();
      dt.items.add(new File([bytes], 'image.png', { type: 'image/png' }));
      document.querySelector('#message').dispatchEvent(new ClipboardEvent('paste', { clipboardData: dt, bubbles: true, cancelable: true }));
    }, PNG.toString('base64'));
    await page.locator('#attached .app-chip[title="image.png"]').waitFor();
    await page.waitForFunction(() => !document.querySelector('#attached .up'));
    check(await page.locator('#attached .app-chip').count() === 2, 'the pasted image shows as a chip too');
    await shot(page, 'attach-chips');
    await box.fill('look at these');
    check(await page.locator('#send').isEnabled(), 'send is enabled with a message');
    await shot(page, 'attach-ready');
    await enter(box);
    await log.getByText(/The user attached the file \.prism\/chats\/[^/]+\/uploads\/.*shot\.png/).first().waitFor({ timeout: 20000 });
    const echoed = await log.locator('.app-msg.assistant').last().innerText();
    check(/uploads\/\d+\/shot\.png/.test(echoed) && /uploads\/\d+\/image\.png/.test(echoed), `the message names both files by path (${echoed.slice(0, 160)})`);
    check(await page.locator('#attached .app-chip').count() === 0, 'the chips go with that message');
    check(await log.locator('.app-msg.user .app-chip').count() === 2, 'the transcript shows the attachments');
    await page.waitForFunction(() => window.__previews.size === 0, null, { timeout: 5000 }).catch(() => {});
    check(await page.evaluate(() => window.__previews.size) === 0, 'the sent pictures let go of their previews');
    await page.waitForFunction(() => [...document.querySelectorAll('#transcript .app-msg.user img.app-thumb')].every((i) => i.complete && i.naturalWidth > 0), null, { timeout: 10000 }).catch(() => {});
    check(await page.evaluate(() => [...document.querySelectorAll('#transcript .app-msg.user img.app-thumb')].every((i) => i.complete && i.naturalWidth > 0)), 'and still show');
    await shot(page, 'attach-sent');
    const saved = echoed.match(/\.prism\/chats\/[^/]+\/uploads\/\d+\/(?:shot|image)\.png/g);
    check(saved?.length === 2 && saved.every(file => fs.existsSync(path.join(demoDir, file))), 'both files are saved under the chat');
    git('check-ignore', '-q', saved[0]);
    check(true, 'the uploads are ignored by git');

    // Attached through + and the file dialog: the focus goes back to the message box, so Enter
    // sends (it never presses + again).
    await box.fill('one more file');
    await page.locator('#attach-btn').click();
    const [chooser] = await Promise.all([page.waitForEvent('filechooser'), page.getByRole('menuitem', { name: /Attach photos or files/ }).click()]);
    await chooser.setFiles({ name: 'enter.txt', mimeType: 'text/plain', buffer: Buffer.from('enter sends') });
    await page.locator('#attached .app-chip[title="enter.txt"]').waitFor();
    await page.waitForFunction(() => !document.querySelector('#attached .up'));
    check(await page.evaluate(() => document.activeElement && document.activeElement.id) === 'message', 'after attaching, the message box has the focus');
    await enter(page.locator('#message'));
    await log.locator('.app-msg.user', { hasText: 'one more file' }).waitFor({ timeout: 10000 });
    check(await page.locator('#attach-sheet').count() === 0, 'Enter after attaching sends and does not open + again');
    await log.getByText(/The user attached the file \.prism\/chats\/[^/]+\/uploads\/.*enter\.txt/).first().waitFor({ timeout: 20000 });
    await shot(page, 'attach-enter-sends');

    // What the person sees travels with the message: a screenshot action, the device block, and an
    // element they pointed at.
    await page.locator('#attach-btn').click();
    check(await page.getByRole('menuitem', { name: /Attach a screenshot/ }).isVisible() && await page.getByRole('menuitem', { name: /Attach photos or files/ }).isVisible(), 'the + offers photos or files, a screenshot, and pointing at something');
    await shot(page, 'attach-sheet');
    await page.keyboard.press('Escape');
    await page.locator('#attach-sheet').waitFor({ state: 'detached' });
    await page.locator('#shot-input').setInputFiles({ name: 'phone.png', mimeType: 'image/png', buffer: PNG });
    await page.locator('#attached .app-chip[title="phone.png"]').waitFor();
    check(await page.locator('#shot-input').getAttribute('accept') === 'image/*', 'the screenshot action takes pictures');
    await page.locator('#attach-btn').click();
    await page.locator('#attach-point').click();
    await page.locator('#attach-sheet').waitFor({ state: 'detached' });
    await page.locator('#mode-chip').click();
    await page.locator('#picked-chip').waitFor();
    check(await page.locator('#mode-sheet').count() === 0, 'the tap that points at something does nothing else');
    await shot(page, 'device-picked');
    await box.fill('the bar got huge');
    await enter(box);
    const lastLine = async (word) => { for (let i = 0; i < 100; i++) { const t = fs.existsSync(`${D}/live-last`) ? fs.readFileSync(`${D}/live-last`, 'utf8') : ''; if (t.includes(word)) return t; await page.waitForTimeout(200); } return ''; };
    const dev = await lastLine('the bar got huge');
    check(/phone\.png/.test(dev) && /mode: (browser tab|Home Screen app)/.test(dev) && /touch: (yes|no)/.test(dev) && /screen: chat/.test(dev) && /picked element: .*mode-chip/.test(dev), `the agent gets the screenshot and the device block (${dev.slice(0, 300)})`);
    const vp = page.viewportSize();
    check(dev.includes(`viewport: ${vp.width} x `), 'the block carries the real viewport width');
    check(await page.locator('#picked-chip').count() === 0, 'the pointed-at element goes with that message only');
    await box.fill('and one more thing');
    await enter(box);
    check(!/picked element/.test(await lastLine('one more thing')) && /viewport:/.test(fs.readFileSync(`${D}/live-last`, 'utf8')), 'the next message does not point at it again, but still carries the device');

    // The agent works: the send button becomes Stop, and the box says it queues.
    await box.fill('slow');
    await enter(box);
    await page.getByRole('button', { name: 'Stop' }).waitFor();
    check(await box.getAttribute('placeholder') === 'Queue a message', 'the box queues while the agent works');
    await shot(page, 'composer-working');
    await box.fill('more');
    await enter(box);
    await log.getByText('handled slow and more').waitFor({ timeout: 20000 });
    await page.getByText('Ready', { exact: true }).waitFor();

    // The chat panel (right): Claude edits a file; the panel lists it, the shared files and the context.
    const readme = path.join(demoDir, 'README.md');
    fs.writeFileSync(`${D}/tools.edit`, [
      { type: 'assistant', message: { content: [{ type: 'tool_use', id: 'e1', name: 'Edit', input: { file_path: readme, old_string: '# Demo', new_string: '# Demo' } }], usage: {} } },
      { type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: 'e1', is_error: false, content: 'edited' }] } },
    ].map((x) => JSON.stringify(x)).join('\n') + '\n');
    await box.fill('edit');
    await enter(box);
    await log.getByText('done edit').waitFor({ timeout: 20000 });
    await page.getByText('Ready', { exact: true }).waitFor();
    const sidePanel = page.locator('#side');
    // Opened by a swipe in from the right edge.
    await page.evaluate(() => {
      const w = innerWidth;
      const at = (x) => new Touch({ identifier: 2, target: document.body, clientX: x, clientY: 300 });
      dispatchEvent(new TouchEvent('touchstart', { touches: [at(w - 4)], changedTouches: [at(w - 4)] }));
      dispatchEvent(new TouchEvent('touchend', { touches: [], changedTouches: [at(w - 160)] }));
    });
    await sidePanel.waitFor();
    check(await menu.isHidden(), 'a swipe from the right edge opens the chat panel, not the menu');
    const groups = await sidePanel.locator('.app-sidegroup').evaluateAll((g) => g.map((x) => x.dataset.group));
    check(groups.join(',') === 'context,changed,shared', `the panel has Context, Files changed and Files shared (${groups})`);
    const changedRow = sidePanel.getByRole('button', { name: 'Changed: README.md' });
    await changedRow.waitFor();
    await changedRow.locator('.app-counts').waitFor();
    check(/\+1\s*−0/.test(await changedRow.locator('.app-counts').innerText()), 'a changed file shows its lines added and removed');
    const sharedRows = sidePanel.getByRole('button', { name: /^Shared: \.prism\/chats\/[^/]+\/uploads\/.*\.png$/ });
    await sharedRows.first().waitFor();
    check(await sharedRows.count() === 3, 'the files shared in this chat are listed');
    check(await sharedRows.first().locator('.app-fileicon').getAttribute('data-icon') === 'image', 'a shared picture shows a picture icon, not a folder');
    const ctxText = await sidePanel.locator('[data-group=context]').innerText();
    check(/Model[\s\S]*Context[\s\S]*Cost[\s\S]*Topic[\s\S]*References/.test(ctxText), `the context names model, context, cost, topic and references (${ctxText.slice(0, 200)})`);
    await shot(page, 'side-panel');
    // Folding a group is remembered: when the panel opens again, and after a reload.
    await sidePanel.getByRole('button', { name: /^Files shared/ }).click();
    check(await sharedRows.count() === 0, 'a group folds');
    await page.keyboard.press('Escape');
    await sidePanel.waitFor({ state: 'hidden' });
    await page.locator('#side-open').click();
    await sidePanel.waitFor();
    check(await sidePanel.getByRole('button', { name: /^Files shared/ }).getAttribute('aria-expanded') === 'false', 'a folded group stays folded when the panel opens again');
    await page.reload();
    await log.getByText('done edit').waitFor({ timeout: 20000 });
    await page.locator('#side-open').click();
    await sidePanel.waitFor();
    check(await sidePanel.getByRole('button', { name: /^Files shared/ }).getAttribute('aria-expanded') === 'false', 'a folded group stays folded after a reload');
    await sidePanel.getByRole('button', { name: 'Changed: README.md' }).waitFor();
    check(true, 'the changed files come back from the saved chat after a reload');
    await sidePanel.getByRole('button', { name: /^Files shared/ }).click();
    await sharedRows.first().waitFor();
    check(await sharedRows.count() === 3, 'the shared files come back from the saved chat after a reload');
    // Items open their targets: a changed file its diff, a shared file the file.
    await sidePanel.getByRole('button', { name: 'Changed: README.md' }).click();
    await page.locator('.app-drow.add', { hasText: 'more words' }).waitFor();
    check(await sidePanel.isHidden(), 'a changed file opens its diff');
    await shot(page, 'side-diff');
    await tab('Chat');
    await page.locator('#side-open').click();
    await sidePanel.waitFor();
    await sharedRows.filter({ hasText: 'shot.png' }).click();
    await page.locator('.app-fv-img').waitFor();
    check(await page.locator('.app-fv-img').evaluate((i) => i.complete), 'a shared picture opens');
    await page.getByRole('button', { name: 'Close' }).click();
    await tab('Chat');
    await log.getByText('done edit').waitFor({ timeout: 20000 });

    // Thinking: shown live inside the turn's group, folded when the turn is done.
    const lines = (l) => l.map((x) => JSON.stringify(x)).join('\n') + '\n';
    fs.writeFileSync(`${D}/tools.think`, lines([
      { type: 'stream_event', event: { type: 'content_block_delta', index: 0, delta: { type: 'thinking_delta', thinking: 'Let me look ' } } },
      { type: 'stream_event', event: { type: 'content_block_delta', index: 0, delta: { type: 'thinking_delta', thinking: 'at the readme.' } } },
      { type: 'assistant', message: { content: [{ type: 'thinking', thinking: 'Let me look at the readme.', signature: 's' }], usage: {} } },
      { type: 'assistant', message: { content: [{ type: 'tool_use', id: 'r1', name: 'Read', input: { file_path: readme } }], usage: {} } },
      { type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: 'r1', is_error: false, content: '# Demo' }] } },
    ]));
    fs.writeFileSync(`${D}/pause.think`, '3');
    const thinkingBefore = await log.locator('details.app-thinking').count();
    await box.fill('think');
    await enter(box);
    const tg = log.locator('details.app-activity').last();
    await tg.locator('.app-thinktext', { hasText: 'Let me look at the readme.' }).waitFor({ timeout: 20000 });
    const thinking = tg.locator('details.app-thinking');
    check(await thinking.evaluate((d) => d.open) && await tg.evaluate((d) => d.open && d.dataset.status === 'running'), 'thinking shows live, open, in the running group');
    await shot(page, 'chat-thinking-live');
    await log.getByText('done think').waitFor({ timeout: 20000 });
    await page.getByText('Ready', { exact: true }).waitFor();
    check(!(await thinking.evaluate((d) => d.open)) && !(await tg.evaluate((d) => d.open)), 'thinking folds when the turn is done');
    const tw = await tg.locator('.app-actwords').innerText();
    check(tw === 'Thought, read 1 file', `the row says it thought and read (${tw})`);
    await shot(page, 'chat-thinking-done');
    check(await log.locator('details.app-thinking').count() === thinkingBefore + 1, 'a turn without thinking shows none');

    // A finished turn's activity group: every collapsed thinking or tool row takes its one row, not
    // the room it would take open (WebKit kept the open height of closed details in a flex column).
    const think = (n, t) => ({ type: 'assistant', message: { content: [{ type: 'thinking', thinking: t, signature: 's' }], usage: {} } });
    const longThought = Array.from({ length: 40 }, (_, i) => `Line ${i} of a long thought about the project layout.`).join('\n');
    const toolSteps = [];
    ['Bash', 'Read', 'Bash', 'Grep'].forEach((name, i) => {
      toolSteps.push({ type: 'assistant', message: { content: [{ type: 'tool_use', id: `g${i}`, name, input: name === 'Bash' ? { command: `echo ${i}` } : name === 'Read' ? { file_path: readme } : { pattern: 'x' } }], usage: {} } });
      toolSteps.push({ type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: `g${i}`, is_error: false, content: Array.from({ length: 30 }, (_, k) => `out ${k}`).join('\n') }] } });
    });
    fs.writeFileSync(`${D}/tools.gap`, lines([think(0, longThought), toolSteps[0], toolSteps[1], think(1, longThought), ...toolSteps.slice(2)]));
    await box.fill('gap');
    await enter(box);
    await log.getByText('done gap').waitFor({ timeout: 20000 });
    await page.getByText('Ready', { exact: true }).waitFor();
    const gg = log.locator('details.app-activity').last();
    await gg.locator('summary.app-actsum').click();
    const rowsOf = () => gg.evaluate((g) => [...g.querySelectorAll('.app-actbody > details')].map((d) => ({ open: d.open, h: d.getBoundingClientRect().height, s: d.querySelector('summary').getBoundingClientRect().height })));
    const body = () => gg.locator('.app-actbody').evaluate((b) => { const c = getComputedStyle(b); return { h: b.getBoundingClientRect().height, sum: [...b.children].reduce((a, k) => a + k.getBoundingClientRect().height, 0), pad: parseFloat(c.paddingTop) + parseFloat(c.paddingBottom) + parseFloat(c.rowGap) * Math.max(0, b.children.length - 1) }; });
    const r0 = await rowsOf();
    check(r0.length >= 4 && r0.every((r) => !r.open), `the finished turn's rows start collapsed (${r0.length})`);
    check(r0.every((r) => r.h < r.s + 6), `each collapsed row is one row high (${r0.map((r) => Math.round(r.h) + '/' + Math.round(r.s)).join(' ')})`);
    // The hidden part of a closed details is out of the layout, not just clipped (iOS Safari kept its open height).
    const hiddenKids = await gg.evaluate((g) => [...g.querySelectorAll('details:not([open])')].flatMap((d) => [...d.children].filter((c) => c.tagName !== 'SUMMARY').map((c) => getComputedStyle(c).display)));
    check(hiddenKids.length >= 4 && hiddenKids.every((x) => x === 'none'), `the body of a closed row is out of the layout (${hiddenKids.length} bodies)`);
    const b0 = await body();
    check(Math.abs(b0.h - (b0.sum + b0.pad)) < 8, `the group is as tall as its rows (${Math.round(b0.h)} vs ${Math.round(b0.sum + b0.pad)})`);
    await shot(page, 'chat-activity-collapsed');
    const first = gg.locator('.app-actbody > details').first();
    await first.locator('summary').click();
    const r1 = (await rowsOf())[0];
    check(r1.open && r1.h > r1.s + 100, `an opened thinking row shows its text (${Math.round(r1.h)})`);
    await first.locator('summary').click();
    const r2 = (await rowsOf())[0];
    const b2 = await body();
    check(!r2.open && r2.h < r2.s + 6 && Math.abs(b2.h - b0.h) < 4, `collapsing it gives the room back (${Math.round(r2.h)}, group ${Math.round(b2.h)} vs ${Math.round(b0.h)})`);

    // Stop keeps the answer so far: the streamed text stays on screen with the stop note (a stop
    // by kill: this fake does not answer the interrupt request while it pauses).
    fs.writeFileSync(`${D}/tools.story`, lines([
      { type: 'stream_event', event: { type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: 'Once upon a time ' } } },
      { type: 'stream_event', event: { type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: 'a fox kept a lantern' } } },
    ]));
    fs.writeFileSync(`${D}/pause.story`, '30');
    const stopsBefore = await log.getByText('Stopped. You can send a new message.').count();
    await box.fill('story');
    await enter(box);
    await log.locator('.app-msg.assistant.partial', { hasText: 'a fox kept a lantern' }).waitFor({ timeout: 20000 });
    await page.getByRole('button', { name: 'Stop' }).click();
    await page.locator('#stop-yes').click();
    await log.getByText('Stopped. You can send a new message.').nth(stopsBefore).waitFor({ timeout: 20000 });
    const kept = log.locator('.app-msg.assistant.stopped', { hasText: 'Once upon a time a fox kept a lantern' });
    check(await kept.count() === 1 && await log.locator('.app-msg.assistant.partial').count() === 0, 'a stopped answer keeps what it had said');
    await shot(page, 'chat-stopped-answer');
    fs.rmSync(`${D}/pause.story`);
    await page.getByText('Ready', { exact: true }).waitFor({ timeout: 20000 });

    // A usage limit: the chat is held, in the kit's purple (never the red of an error), with its
    // reset words, in the header, the menu and the dashboard; the next message ends the hold.
    const resetsAt = Math.floor(Date.now() / 1000) + 3 * 3600;
    fs.writeFileSync(`${D}/tools.limit`, lines([{ type: 'rate_limit_event', rate_limit_info: { status: 'rejected', resetsAt } }]));
    await box.fill('limit');
    await enter(box);
    await log.getByText('done limit').waitFor({ timeout: 20000 });
    const held = page.locator('#chat-status .ui-status[data-status=usage]');
    await held.waitFor({ timeout: 10000 });
    const heldWords = (await held.innerText()).trim();
    check(/^Held by a usage limit, until \d{1,2}:\d\d$/.test(heldWords), `the header says it is held, with the reset (${heldWords})`);
    const heldInk = await held.evaluate((el) => getComputedStyle(el).color);
    const redInk = await page.evaluate(() => { const p = document.createElement('span'); p.dataset.status = 'error'; p.className = 'ui-status'; document.body.append(p); const c = getComputedStyle(p).color; p.remove(); return c; });
    check(heldInk !== redInk, `held is not drawn in the error colour (${heldInk} vs ${redInk})`);
    check(await log.locator('.app-note.error, .app-note[data-status=error]').filter({ hasText: 'usage limit' }).count() === 0, 'the limit is not shown as a red error');
    await shot(page, 'chat-held');
    await openMenu();
    await menu.locator('.app-navchat[data-status=usage]').first().waitFor({ timeout: 10000 });
    check(true, 'the chat list marks the held chat purple');
    await menu.locator('.app-navtop', { hasText: 'Home' }).click();
    const heldCard = page.locator('.app-card[data-state=held][data-status=usage]', { hasText: 'demo' });
    await heldCard.waitFor({ timeout: 10000 });
    check((await heldCard.innerText()).includes('Held by a usage limit'), 'the dashboard card says held by a usage limit');
    await shot(page, 'home-held');
    await openProject('demo');
    await box.fill('limit over');
    await enter(box);
    await log.getByText('echo limit over').waitFor({ timeout: 20000 });
    await page.getByText('Ready', { exact: true }).waitFor();
    check(await page.locator('#chat-status .ui-status[data-status=usage]').count() === 0, 'the next message ends the hold');

    // Modes: Ask by default, Code and Plan beside the model; /ask, /code and /plan do the same.
    const modeChip = page.locator('#mode-chip');
    check((await modeChip.innerText()).trim().startsWith('Ask'), 'a chat is in Ask mode');
    await modeChip.click();
    const modeSheet = page.getByRole('dialog', { name: 'Mode' });
    await modeSheet.waitFor();
    check(await modeSheet.getByRole('menuitemradio').count() === 3, 'the mode sheet offers Ask, Code and Plan');
    await shot(page, 'mode-sheet');
    await modeSheet.getByRole('menuitemradio', { name: /^Code/ }).click();
    await modeSheet.getByRole('button', { name: 'Done' }).click();
    await page.waitForFunction(() => document.querySelector('#mode-chip').dataset.mode === 'code');
    check((await modeChip.innerText()).trim().startsWith('Code'), 'the chip says Code');
    // A Code turn makes a file: its row offers Undo, Changes shows the file, Undo removes it.
    const made = path.join(demoDir, 'code.txt');
    fs.writeFileSync(`${D}/tools.codeedit`, lines([
      { type: 'assistant', message: { content: [{ type: 'tool_use', id: 'w1', name: 'Write', input: { file_path: made, content: 'draft\n' } }], usage: {} } },
      { type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: 'w1', is_error: false, content: 'written' }] } },
      { type: 'assistant', message: { content: [{ type: 'tool_use', id: 'w2', name: 'Edit', input: { file_path: made, old_string: 'draft', new_string: 'made by code' } }], usage: {} } },
      { type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: 'w2', is_error: false, content: 'edited' }] } },
    ]));
    fs.writeFileSync(`${D}/run.codeedit`, `printf 'made by code\\n' > '${made}'`);
    const startCount = () => Number(fs.readFileSync(`${D}/starts`, "utf8"));
    await box.fill('codeedit');
    await enter(box);
    await log.getByText('done codeedit').waitFor({ timeout: 20000 });
    await page.getByText('Ready', { exact: true }).waitFor();
    const codeArgv = fs.readFileSync(`${D}/argv.${startCount()}`, 'utf8').split('\0');
    const toolsArg = codeArgv[codeArgv.indexOf('--tools') + 1];
    check(toolsArg === 'Read,Edit,Write,Bash' && codeArgv.includes('Bash(*)'), `a Code turn runs with the run role's tools and permissions (${toolsArg})`);
    check(fs.existsSync(made), 'the Code turn made its file');
    const cg = log.locator('details.app-activity').last();
    const undo = cg.getByRole('button', { name: 'Undo this turn' });
    await undo.waitFor({ timeout: 10000 });
    check(!(await cg.evaluate((d) => d.open)), 'the Undo sits on the one-line row');
    check(await cg.locator('.app-actwords').innerText() === 'Edited 1 file', 'two writes to one file count once');
    await shot(page, 'chat-code-turn');
    fs.writeFileSync(made, 'later save\n');
    await cg.getByRole('button', { name: 'Show changes' }).click();
    const review = page.locator('.app-viewer');
    await review.locator('.app-drow.add .t').filter({ hasText: 'made by code' }).waitFor();
    check(!(await review.innerText()).includes('later save'), 'the turn diff excludes later saves');
    await review.getByRole('button', { name: 'Back' }).click();
    fs.writeFileSync(made, 'made by code\n');
    await tab('Files');
    await page.getByRole('button', { name: 'Changes', exact: true }).click();
    await page.getByRole('button', { name: 'New: code.txt' }).waitFor({ timeout: 10000 });
    await tab('Chat');
    await page.locator('#side-open').click();
    await sidePanel.waitFor();
    check(await sidePanel.getByRole('button', { name: 'Changed: code.txt' }).count() === 1, 'the chat panel lists the file the Code turn made');
    check(await sidePanel.getByRole('button', { name: 'Undo this turn' }).count() === 1, 'the chat panel offers Undo this turn');
    await shot(page, 'side-undo');
    await page.keyboard.press('Escape');
    await sidePanel.waitFor({ state: 'hidden' });
    await log.locator('details.app-activity').last().getByRole('button', { name: 'Undo this turn' }).click();
    await page.getByRole('dialog', { name: 'Undo this turn?' }).getByRole('button', { name: 'Undo this turn' }).click();
    await log.locator('.app-undone').last().waitFor({ timeout: 10000 });
    check(!fs.existsSync(made), 'Undo removes the file the turn made');
    await log.getByText(/back as they were before that turn/).waitFor();
    await shot(page, 'chat-code-undone');
    // Slash commands switch the mode on the chip too.
    await box.fill('/plan');
    await enter(box);
    await page.waitForFunction(() => document.querySelector('#mode-chip').dataset.mode === 'plan');
    check(true, '/plan switches to Plan mode');
    // In Plan mode a message is the idea: the interview of Plan it with me answers with a
    // numbered draft and how to answer by line number.
    const oneshots = () => Number(fs.existsSync(`${D}/oneshot`) ? fs.readFileSync(`${D}/oneshot`, 'utf8') : 0);
    fs.writeFileSync(`${D}/reply.${oneshots() + 1}`, 'Stage: drafts\\n## Area 1 of 1: Tags\\n[1] A tag is written #word.\\n[2] Tags list in the sidebar. (assumed)');
    await box.fill('tags for notes');
    await enter(box);
    const draft = log.locator('.app-msg.assistant').last();
    await draft.getByText('Area 1 of 1: Tags').waitFor({ timeout: 20000 });
    check(await log.getByText(/^(Code|Plan) mode:/).count() === 0, 'mode changes leave no transcript notes');
    const draftText = await draft.innerText();
    check(/A tag is written #word\./.test(draftText) && /Tags list in the sidebar\. +\[assumed\]/.test(draftText), `the draft shows numbered lines (${draftText.slice(0, 160)})`);
    check(await draft.locator('ol li').count() === 2 && await draft.locator('ol').getAttribute('start') === null, 'the lines are numbered 1 and 2');
    check(/Answer lines by number/.test(draftText), 'the draft says how to answer by line number');
    await page.getByText('Ready', { exact: true }).waitFor();
    await shot(page, 'chat-plan-draft');
    const plans = fs.readdirSync(path.join(demoDir, '.prism', 'plans')).filter((f) => fs.existsSync(path.join(demoDir, '.prism', 'plans', f, 'plan.json')));
    check(plans.length >= 1, `the plan is saved where the Plan screen reads it (${plans})`);
    await box.fill('/ask');
    await enter(box);
    await page.waitForFunction(() => document.querySelector('#mode-chip').dataset.mode === 'ask');
    check(true, '/ask switches back to Ask mode');
    await page.reload();
    await log.getByText('done codeedit').waitFor({ timeout: 20000 });
    check((await page.locator('#mode-chip').innerText()).trim().startsWith('Ask'), 'the mode is kept with the chat');
    const past = log.locator('details.app-activity');
    check(await past.count() >= 3 && !(await past.evaluateAll((g) => g.some((d) => d.open))), 'replayed turns show their one-line rows');
    check(await log.locator('.app-undo').count() === 0, 'an undone turn offers no Undo after a reload');

    // Files: the tree, a file with line numbers and colours, an image, a binary, search, ignored.
    await tab('Files');
    check((await crumbs.innerText()).includes('Files'), 'the top bar says Files');
    await page.getByRole('button', { name: 'Folder src' }).waitFor();
    check(await page.getByRole('button', { name: 'Folder .git' }).count() === 0 && await page.getByRole('button', { name: 'Folder skip' }).count() === 0, '.git and ignored folders are hidden');
    await shot(page, 'files-tree');
    const sizeText = await page.locator('.app-fsize').first().evaluate((e) => {
      const node = e.querySelector('bdi').firstChild;
      const t = node.textContent;
      const r = document.createRange();
      r.setStart(node, 0); r.setEnd(node, 1);
      const first = r.getBoundingClientRect().left;
      r.setStart(node, t.length - 1); r.setEnd(node, t.length);
      return { t, numberFirst: first < r.getBoundingClientRect().left };
    });
    check(/^\d[\d.,]* (B|KB|MB|GB)$/.test(sizeText.t) && sizeText.numberFirst, `a size reads number then unit (${JSON.stringify(sizeText)})`);
    await page.getByRole('button', { name: 'Folder src' }).click();
    await page.getByRole('button', { name: 'File app.js' }).click();
    await page.locator('.app-code').waitFor();
    check((await page.locator('.app-gutter').innerText()).trim() === '1\n2', 'a file shows line numbers');
    check(await page.locator('.app-src .hljs-keyword').count() > 0 && await page.locator('.app-src .hljs-string').count() > 0 && await page.locator('.app-src .hljs-comment').count() > 0, 'keywords, strings and comments are coloured (highlight.js)');
    const kw = await page.locator('.app-src .hljs-keyword').first().evaluate((e) => getComputedStyle(e).color);
    const plain = await page.locator('.app-src').evaluate((e) => getComputedStyle(e).color);
    check(kw !== plain, `keywords take a token colour (${kw} vs ${plain})`);
    const over = await page.evaluate(() => ['.app-fv', '.app-code'].map((q) => getComputedStyle(document.querySelector(q)).overscrollBehaviorX + '/' + getComputedStyle(document.querySelector(q)).overscrollBehaviorY));
    check(over.every((v) => v === 'none/none'), `a file stops at its edges: no overscroll (${over})`);
    check(await page.getByRole('link', { name: 'Save app.js' }).count() === 1, 'a file from Files has Save');
    await shot(page, 'files-code');
    await page.getByRole('button', { name: 'Close' }).click();
    await page.getByRole('button', { name: 'File pic.png' }).click();
    await page.locator('.app-fv-img').waitFor();
    check(await page.locator('.app-fv-img').evaluate((i) => i.complete), 'an image is shown as an image');
    await page.getByRole('button', { name: 'Close' }).click();
    await page.getByRole('button', { name: 'File data.bin' }).click();
    await page.getByText(/can't be shown here/).waitFor();
    await page.getByRole('button', { name: 'Close' }).click();
    await page.getByLabel('Search files by name').fill('app');
    await page.getByRole('button', { name: 'File src/app.js' }).waitFor();
    await shot(page, 'files-search');
    await page.getByLabel('Search files by name').fill('hidden');
    await page.getByText('No file has that in its name.').waitFor();
    await page.getByLabel('Show ignored').check();
    await page.getByRole('button', { name: 'File skip/hidden.txt' }).waitFor();
    await page.getByLabel('Show ignored').uncheck();
    await page.getByLabel('Search files by name').fill('');
    // Changes: grouped, a file's diff, a commit's diff.
    await page.getByRole('button', { name: 'Changes', exact: true }).click();
    await page.getByRole('button', { name: 'Changed: README.md' }).waitFor();
    await page.getByRole('button', { name: 'New: notes.txt' }).waitFor();
    await page.getByRole('button', { name: 'Deleted: old.txt' }).waitFor();
    await shot(page, 'changes');
    await page.getByRole('button', { name: 'Changed: README.md' }).click();
    await page.locator('.app-drow.add', { hasText: 'more words' }).waitFor();
    check(await page.locator('.app-drow.add', { hasText: 'more words' }).locator('.n.w').innerText() === '2', 'an added line shows its new line number');
    check(await page.locator('.app-drow.ctx', { hasText: '# Demo' }).count() === 1, 'the unchanged line around it shows');
    check(await page.locator('.app-dfile .app-counts').innerText().then((t) => /\+1\s*−0/.test(t)), 'the file names its lines added and removed');
    await shot(page, 'changes-diff');
    await page.getByRole('button', { name: 'Back' }).click();
    // A long file: only the lines around the change, the rest behind Show more.
    await page.getByRole('button', { name: 'Changed: long.txt' }).click();
    await page.locator('.app-drow.add', { hasText: 'line twenty' }).waitFor();
    const before = await page.locator('.app-drow').count();
    check(before < 12, `unchanged lines are folded away (${before} rows)`);
    const more = page.getByRole('button', { name: /^Show \d+ more unchanged lines$/ });
    check(await more.count() === 2, 'Show more above and below the change');
    await shot(page, 'changes-diff-long');
    await more.first().click();
    check(await page.locator('.app-drow').count() > before, 'Show more opens the folded lines');
    check(await page.locator('.app-drow.ctx .t').evaluateAll((t) => t.some((x) => x.textContent === 'line 1')), 'the first line shows after Show more');
    const dvOver = await page.evaluate(() => [...document.querySelectorAll('.app-dv, .app-diff')].map((e) => getComputedStyle(e).overscrollBehaviorY));
    check(dvOver.length > 0 && dvOver.every((v) => v === 'none'), `a diff stops at its edges (${dvOver})`);
    await page.getByRole('button', { name: 'Back' }).click();
    // See all: every change, the new (untracked) file too.
    await page.getByRole('button', { name: 'See all', exact: true }).click();
    await page.locator('.app-dfile').first().waitFor();
    const dfiles = await page.locator('.app-dfile .name').allInnerTexts();
    check(dfiles.includes('notes.txt') && dfiles.includes('README.md'), `See all includes the new file (${dfiles})`);
    await page.getByRole('button', { name: 'Back' }).click();
    await page.getByRole('button', { name: 'Commit: change greeting' }).click();
    await page.locator('.app-drow.add', { hasText: 'say hello' }).waitFor();
    check(await page.locator('.app-drow.del', { hasText: 'say hi' }).count() === 1, "a commit's diff shows what it removed and added");
    check(await page.locator('.app-drow.add .hljs-string').count() > 0, 'a diff is coloured by the file type');
    await shot(page, 'commit-diff');
    await page.getByRole('button', { name: 'Back' }).click();
    // A path that climbs out is refused.
    const esc = await page.evaluate(async (p) => {
      const out = [];
      for (const [m, params] of [['files.read', { file: '../outside' }], ['files.read', { file: '/etc/passwd' }], ['files.list', { dir: '..' }], ['git.diff', { file: '../x' }]]) {
        try { await rpc.call(m, { path: p, ...params }); out.push('allowed'); } catch (e) { out.push(e.type); }
      }
      return out;
    }, path.resolve(demoDir));
    check(esc.every((t) => t === 'bad_path'), `paths that escape the project are refused (${esc})`);

    // A live session started without a saved chat shows in the tree and opens.
    const otherPath = await page.evaluate(() => app.projects.find((x) => x.name === 'other').path);
    const live = await page.evaluate(async (p) => {
      const r = await rpc.call('session.start', { path: p, routed: true });
      await rpc.call('session.send', { path: p, id: r.id, text: 'an older conversation' });
      return r.id;
    }, otherPath);
    // The chat record takes the first message a moment after the send; the menu lists chats as it opens.
    for (let i = 0; i < 40; i++) {
      const got = await page.evaluate((p) => rpc.call('chats', { path: p }).then((r) => r.chats.some((c) => /older conversation/.test(c.title))), otherPath);
      if (got) break;
      await page.waitForTimeout(500);
    }
    await openMenu();
    await menu.locator('.app-navchat', { hasText: /older conversation|Chat started/ }).waitFor({ timeout: 20000 });
    await shot(page, 'menu-unsaved-chat');
    await menu.locator('.app-navchat', { hasText: /older conversation|Chat started/ }).click();
    await log.getByText('echo an older conversation').waitFor({ timeout: 20000 });
    check((await crumbs.innerText()).includes('older conversation') || (await crumbs.innerText()).includes('Chat started'), 'the top bar shows the chat name');
    await shot(page, 'unsaved-chat-open');
    // A holder killed the way a crash does it: no goodbye, its files left as they are (and the
    // fake claude it ran goes too).
    const dead = (pid) => { try { return /^\S+ \(.*\) [ZX]/.test(fs.readFileSync(`/proc/${pid}/stat`, 'utf8')); } catch (e) { return true; } };
    const crash = async (id) => {
      let pid;
      for (let i = 0; i < 40 && !pid; i++) { pid = stateOf(id).pid; if (!pid) await page.waitForTimeout(50); }
      check(pid > 0, `the holder of ${id} has a pid`);
      const kids = [];
      try {
        for (const t of fs.readdirSync(`/proc/${pid}/task`)) {
          try { kids.push(...fs.readFileSync(`/proc/${pid}/task/${t}/children`, 'utf8').split(/\s+/).filter(Boolean)); } catch (e) {}
        }
      } catch (e) {}
      try { process.kill(pid, 'SIGKILL'); } catch (e) {}
      for (const k of kids) { try { process.kill(Number(k), 'SIGKILL'); } catch (e) {} }
      for (let i = 0; i < 100 && !dead(pid); i++) await page.waitForTimeout(50);
      check(dead(pid), `the holder of ${id} is killed`);
    };
    const liveOf = (id) => path.join(ROOT, 'other/.prism/runs/live', id);
    const stateOf = (id) => { try { return JSON.parse(fs.readFileSync(path.join(liveOf(id), 'state.json'), 'utf8')); } catch (e) { return {}; } };
    const eventsOf = (id) => { try { return fs.readFileSync(path.join(liveOf(id), 'events.jsonl'), 'utf8'); } catch (e) { return ''; } };
    // A chat whose holder died in its first turn (the web service stopped mid-way): the record has
    // the message and no session yet, Claude's transcript has the turn. It is still in the menu,
    // titled by its first message, and opens with its earlier messages and answer.
    const TD = process.env.PRISM_TEST_DIR;
    fs.writeFileSync(path.join(TD, 'tools.Tell me about the project.'), '');
    fs.writeFileSync(path.join(TD, 'pause.Tell me about the project.'), '30');
    const orphan = await page.evaluate(async (p) => {
      const r = await rpc.call('session.start', { path: p, chat: 'new' });
      await rpc.call('session.send', { path: p, id: r.id, text: 'Tell me about the project.' });
      return r.id;
    }, otherPath);
    let ostate = {};
    for (let i = 0; i < 60; i++) {
      ostate = stateOf(orphan);
      let rec = '';
      try { rec = ostate.chat ? fs.readFileSync(path.join(ROOT, 'other/.prism/chats', ostate.chat, 'index.json'), 'utf8') : ''; } catch (e) {}
      if (ostate.session_id && /Tell me about the project/.test(rec)) break;
      await page.waitForTimeout(500);
    }
    check(ostate.status === 'working', 'the first turn is still running when its holder dies');
    await crash(orphan);
    fs.rmSync(path.join(TD, 'tools.Tell me about the project.'));
    fs.rmSync(path.join(TD, 'pause.Tell me about the project.'));
    const idx = JSON.parse(fs.readFileSync(path.join(ROOT, 'other/.prism/chats', ostate.chat, 'index.json'), 'utf8'));
    check(idx.threads[0].session === '', 'the record has no session yet, as a crash leaves it');
    const tdir = path.join(process.env.WEB_HOME, '.claude/projects/orphan');
    fs.mkdirSync(tdir, { recursive: true });
    fs.writeFileSync(path.join(tdir, `${ostate.session_id}.jsonl`), [
      { type: 'user', message: { content: 'Tell me about the project.' } },
      { type: 'assistant', uuid: 'o1', message: { content: [{ type: 'text', text: 'It is a show controller.' }] } },
    ].map((l) => JSON.stringify(l)).join('\n') + '\n');
    await openProject('demo');
    await openProject('other');
    await openMenu();
    await menu.locator('.app-navchat', { hasText: /^Tell me about the project/ }).waitFor({ timeout: 20000 });
    check(true, 'a chat whose holder died in its first turn is in the menu with its first message as title');
    await menu.locator('.app-navchat', { hasText: /^Tell me about the project/ }).click();
    await log.getByText('It is a show controller.').waitFor({ timeout: 20000 });
    check(await log.getByText('Tell me about the project.').count() > 0, 'the recovered chat opens with its earlier messages');
    const resumed = await page.evaluate(() => chat.id);
    await page.waitForFunction(() => chat.id && !chat.starting, null, { timeout: 20000 });
    check(fs.readFileSync(path.join(ROOT, 'other/.prism/chats', ostate.chat, 'index.json'), 'utf8').includes(ostate.session_id), `the chat goes on in the session its holder had (${resumed})`);

    // An explicit new chat never joins a session that runs already: a link drop before its first
    // message reached Prism, the message queued, and the reconnect send it to a chat of its own.
    const earlier = await page.evaluate((p) => rpc.call('sessions', { path: p }).then((r) => r.sessions), otherPath);
    check(earlier.some((r) => !r.stale && r.status !== 'stopped' && r.status !== 'error'), 'another session of the project is live');
    // New chat of this project (the menu's first New chat is the first project's).
    await page.evaluate(() => newChat());
    await page.getByText('Ask about other').waitFor();
    const linkDown = () => page.evaluate(() => { window.__connect = rpc.connect; rpc.connect = () => {}; rpc.drop(rpc.ws, 'test'); });
    // Back the way a phone comes back (pageshow, online): the retry timer is replaced, not doubled.
    const linkUp = () => page.evaluate(() => { rpc.connect = window.__connect; rpc.wake('online'); });
    await linkDown();
    await page.getByText('Reconnecting…').waitFor();
    await box.fill('which chat am I in');
    await enter(box);
    check(await page.evaluate(() => chat.outbox.length) === 1, 'the message waits while the link is down');
    // Pause the reply at the same point as a slow holder, then retry
    // admission with the original message and attachment.
    await page.evaluate(() => {
      const real = rpc.call.bind(rpc);
      window.__startCall = rpc.call;
      rpc.call = async (method, p, notify, ms) => {
        if (method === 'session.start') {
          notify?.('session.progress', { message: 'This session is still starting.' });
          await new Promise((resume) => { window.__ready = resume; });
        }
        if (method === 'session.send' && !window.__retryCid) {
          window.__retryCid = p.cid;
          notify?.('session.progress', { message: 'This session is still starting.' });
          await new Promise((resume) => { window.__admit = resume; });
          throw Object.assign(new Error('state.lock busy'), { type: 'session_retry', summary: 'Prism could not reach this chat. Try again.', action: 'Try again' });
        }
        return real(method, p, notify, ms);
      };
    });
    await linkUp();
    await page.locator('#chat-status [data-status="running"]', { hasText: 'This session is still starting.' }).waitFor();
    check(await page.evaluate(() => chat.starting && !chat.id && chat.outbox.length === 1), 'progress is not admission');
    await page.evaluate(() => __ready());
    await page.waitForFunction(() => window.__admit && chat.attached && !chat.starting);
    check((await page.locator('#chat-status').innerText()).includes('This session is still starting.'), 'an attached sender sees progress too');
    await page.evaluate(() => __admit());
    const refusedSend = log.locator('.app-note.error', { hasText: 'Prism could not reach this chat' });
    await refusedSend.waitFor();
    check(await page.evaluate(() => chat.attached && chat.outbox[0]?.cid === __retryCid), 'retry preserves attachment and id');
    check(!(await refusedSend.locator('details').evaluate((d) => d.open)), 'technical details start closed');
    await refusedSend.getByRole('button', { name: 'Try again' }).click();
    await page.evaluate(() => { rpc.call = window.__startCall; });
    await log.getByText('echo which chat am I in').waitFor({ timeout: 20000 });
    const fresh = await page.evaluate(() => chat.id);
    check(!earlier.some((r) => r.id === fresh), `the new chat got a session of its own (${fresh})`);
    check(earlier.every((r) => !eventsOf(r.id).includes('which chat am I in')), 'no other conversation got the message');

    // Switching chats while a message waits for its acknowledgement: each message reaches its own
    // chat, and the chat switched to sends at once.
    await page.evaluate(() => {
      const real = rpc.call.bind(rpc);
      window.__call = rpc.call;
      rpc.call = (m, p, n, ms) => {
        if (m === 'session.send' && p.text === 'slow ack') window.__sentPick = p;
        const r = real(m, p, n, ms);
        return m === 'session.send' && p.text === 'slow ack' ? r.then((v) => new Promise((ok) => setTimeout(() => ok(v), 3000))) : r;
      };
    });
    await page.evaluate(() => setPick({ model: 'auto', effort: 'low' }));
    await page.waitForFunction(() => !chat.outbox.length);
    // Another tab writes its own choice before this tab sends.
    await page.evaluate(() => localStorage.setItem(pickKey(), JSON.stringify({ model: 'auto', effort: 'high' })));
    await box.fill('slow ack');
    await enter(box);

    await page.waitForFunction(() => window.__sentPick);
    check(await page.evaluate(() => __sentPick.model === 'auto' && __sentPick.effort === 'low'), 'the message carries its own model and effort');
    // New chat of this project (the menu's first New chat is the first project's).
    await page.evaluate(() => newChat());
    await page.getByText('Ask about other').waitFor();
    check(await page.evaluate(() => away.size) === 1, 'the left chat keeps its waiting message');
    await box.fill('in the second chat');
    await enter(box);
    await log.getByText('echo in the second chat').waitFor({ timeout: 20000 });
    const second = await page.evaluate(() => chat.id);
    check(second !== fresh, 'the second chat has a session of its own');
    for (let i = 0; i < 40 && !eventsOf(fresh).includes('echo slow ack'); i++) await page.waitForTimeout(250);
    check(eventsOf(fresh).includes('echo slow ack') && !eventsOf(second).includes('slow ack'), 'the slow message reached the chat it was typed in');
    await page.waitForFunction(() => !away.size && !chat.outbox.length, null, { timeout: 10000 });
    check(!eventsOf(fresh).includes('in the second chat'), 'the second chat\'s message went nowhere else');
    await page.evaluate(() => { rpc.call = window.__call; });
    // Refusing one send leaves the next one in place, even after leaving and returning.
    await linkDown();
    await page.evaluate(([a, b]) => {
      const call = rpc.call.bind(rpc);
      window.__attempts = [];
      rpc.call = (method, p, ...rest) => {
        if (method === 'session.send') {
          __attempts.push(p.text);
          if (p.text === 'refused') return Promise.reject(Object.assign(new Error('refused'), { type: 'bad_path' }));
        }
        return call(method, p, ...rest);
      };
      send('refused');
      send('before leaving');
      switchChat(b);
      switchChat(a);
      send('after returning');
    }, [{ id: stateOf(second).chat, session: second }, { id: stateOf(fresh).chat, session: fresh }]);
    await linkUp();
    await page.waitForFunction(() => rpc.up && !away.size && !chat.outbox.length);
    check(await page.evaluate(() => __attempts.join() === 'refused,before leaving,after returning'), 'one queue sends in order past a refusal');
    check(await box.inputValue() === 'refused', 'a refused message is ready to edit and resend');
    await box.fill('');
    await log.getByText('echo after returning').waitFor({ timeout: 20000 });
    check(eventsOf(second).includes('echo before leaving'), 'the send behind the refusal reached its chat');
    await page.evaluate(() => { rpc.call = window.__call; });
    // A late refusal belongs to the chat we left, even after its queue empties.
    await page.evaluate((other) => {
      rpc.call = (method, p, ...rest) => method === 'session.send'
        ? Promise.reject(Object.assign(new Error('refused'), { type: 'version' }))
        : window.__call.call(rpc, method, p, ...rest);
      send('background draft');
      switchChat(other);
    }, { id: stateOf(fresh).chat, session: fresh });
    check(await box.inputValue() === '', 'a late refusal never fills a different chat');
    await page.evaluate((back) => { rpc.call = window.__call; switchChat(back); },
      { id: stateOf(second).chat, session: second });
    check(await box.inputValue() === 'background draft', 'the refused text follows its own chat');
    await enter(box);
    await log.getByText('echo background draft').waitFor({ timeout: 20000 });
    await page.evaluate(() => {
      rpc.call = (method, p, ...rest) => method === 'session.control' && p.cmd === 'mode'
        ? Promise.reject(Object.assign(new Error('refused'), { type: 'version' }))
        : window.__call.call(rpc, method, p, ...rest);
      chat.modeWant = 'ask';
      send('mode draft');
    });
    check(await box.inputValue() === 'mode draft', 'a failed mode change keeps the unsent message');
    await page.evaluate(() => { rpc.call = window.__call; });
    await enter(box);
    await log.getByText('echo mode draft').waitFor({ timeout: 20000 });
    // A mode change made while messages still wait in the outbox goes behind them, never ahead:
    // the first send is held back, so the second waits in the outbox when the mode is changed.
    await page.evaluate(() => {
      window.__order = [];
      rpc.call = (method, p, ...rest) => {
        if (method === 'session.send') {
          window.__order.push('send:' + p.text);
          return new Promise((r) => setTimeout(r, 500)).then(() => window.__call.call(rpc, method, p, ...rest));
        }
        if (method === 'session.control' && p.cmd === 'mode') window.__order.push('mode:' + p.mode);
        return window.__call.call(rpc, method, p, ...rest);
      };
      window.__wasMode = modeNow();
      send('order one'); send('order two'); setMode(window.__wasMode === 'code' ? 'ask' : 'code');
    });
    await page.waitForFunction(() => window.__order.length === 3 && !chat.outbox.length, null, { timeout: 20000 });
    const orderSaw = await page.evaluate(() => ({ order: window.__order.join(), was: window.__wasMode }));
    check(orderSaw.order === `send:order one,send:order two,mode:${orderSaw.was === 'code' ? 'ask' : 'code'}`, `a mode change goes in order behind the messages before it (${orderSaw.order})`);
    await page.evaluate(() => { rpc.call = window.__call; });
    await log.getByText('echo order two').waitFor({ timeout: 20000 });
    await page.waitForFunction(() => !chat.busy, null, { timeout: 20000 });
    await page.evaluate(() => setMode(window.__wasMode));
    await page.waitForFunction(() => modeNow() === window.__wasMode && !chat.outbox.length, null, { timeout: 10000 });
    // A message typed while the link is down, then the chat left: it still goes to its own chat.
    await linkDown();
    await page.getByText('Reconnecting…').waitFor();
    await box.fill('left behind');
    await enter(box);
    await page.evaluate(() => newChat());
    check(await page.evaluate(() => away.size) === 1, 'the left chat keeps its message while the link is down');
    await linkUp();
    for (let i = 0; i < 60 && !eventsOf(second).includes('echo left behind'); i++) await page.waitForTimeout(250);
    check(eventsOf(second).includes('echo left behind'), 'a message of a chat left while offline reaches that chat when the link is back');
    check(!eventsOf(fresh).includes('left behind'), 'and no other chat');
    await page.waitForFunction(() => !away.size, null, { timeout: 10000 });

    // A holder killed while the page looks at its chat: the next message is not lost to it. The
    // chat opens again and the message is answered there, once.
    await openMenu();
    await menu.locator('.app-navchat', { hasText: /^which chat/ }).first().click();
    await log.getByText('echo which chat am I in').waitFor({ timeout: 20000 });
    await page.waitForFunction((id) => chat.id === id && chat.attached, fresh, { timeout: 10000 });
    await crash(fresh);
    await page.evaluate(() => { chat.modeWant = 'ask'; });
    await box.fill('after the crash');
    await enter(box);
    await log.getByText('echo after the crash').waitFor({ timeout: 30000 });
    check(await log.locator('.app-msg.user', { hasText: /^after the crash$/ }).count() === 1, 'the message shows once');
    const healed = await page.evaluate(() => chat.id);
    check(healed !== fresh && !eventsOf(fresh).includes('echo after the crash'), `the chat went on in a new holder (${healed})`);
    check(await log.getByText('echo which chat am I in').count() === 1, 'the conversation shows once after it opened again');
    await shot(page, 'holder-crash-recovered');
    // Killed while nothing is sent: the page sees it, says so in red, and opens the chat again.
    await crash(healed);
    await log.locator('.app-note.error', { hasText: 'The program running this chat stopped' }).waitFor({ timeout: 20000 });
    await page.waitForFunction((id) => chat.id && chat.id !== id && chat.attached, healed, { timeout: 20000 });
    await shot(page, 'holder-crash-noticed');
    await box.fill('still there');
    await enter(box);
    await log.getByText('echo still there').waitFor({ timeout: 20000 });
    check(true, 'a holder that died is noticed and the chat goes on');

    // Two devices open the same saved chat at the same moment, from lists fetched before: one
    // holder runs it, and both pages are on it.
    const shared = await page.evaluate(() => chat.topics.chat);
    const was = await page.evaluate(() => chat.id);
    await page.evaluate(({ p, id }) => rpc.call('session.control', { path: p, id, cmd: 'stop' }), { p: otherPath, id: was });
    for (let i = 0; i < 100 && stateOf(was).status !== 'stopped'; i++) await page.waitForTimeout(100);
    check(stateOf(was).status === 'stopped', 'the chat is saved, with no holder');
    await page.evaluate(() => newChat());
    const page2 = await ctx.newPage();
    page2.on('pageerror', (e) => { console.error('page error (second page)', e); process.exitCode = 1; });
    await page2.goto(url);
    await page2.waitForFunction(() => rpc.up);
    await page2.evaluate((p) => { setProject(p); show('chat'); }, otherPath);
    await page2.waitForFunction((p) => chat.path === p, otherPath);
    await Promise.all([page, page2].map((pg) => pg.evaluate((id) => switchChat({ id }), shared)));
    const both = await Promise.all([page, page2].map((pg) => pg.waitForFunction(() => chat.id && chat.attached && chat.id, null, { timeout: 20000 }).then((v) => v.jsonValue())));
    const holders = fs.readdirSync(path.join(ROOT, 'other/.prism/runs/live')).filter((id) => {
      const s = stateOf(id);
      return s.chat === shared && s.status !== 'stopped' && s.status !== 'error' && !dead(s.pid);
    });
    check(both[0] === both[1] && holders.length === 1 && holders[0] === both[0], `both pages are on the one holder of the chat (${both}; holders ${holders})`);
    // The desktop sends an ordered interrupt to this same holder. The other
    // viewer must also leave the running state, even without a result line.
    await page2.evaluate(() => rpc.call('session.send', { path: chat.path, id: chat.id, text: 'slow', cid: 'desktop-slow' }));
    await log.locator('details.app-tool[data-status="running"]').last().waitFor({ state: 'attached', timeout: 20000 });
    check(await page.evaluate(() => chat.busy), 'the phone sees the other viewer working');
    await page2.evaluate(() => rpc.call('session.control', { path: chat.path, id: chat.id, cmd: 'interrupt', ordered: true }));
    await log.getByText('Stopped. You can send a new message.').waitFor();
    check(await page.evaluate(() => !chat.busy && !chat.turn), 'the holder confirmed Stop to the phone');
    await page2.close();
    await openProject('demo');

    // Settings: a memory is listed, added and removed; Check setup; theme.
    await openProject('demo');
    await openMenu();
    await menu.locator('.app-navtop', { hasText: 'Settings' }).click();
    check((await crumbs.innerText()).includes('Settings'), 'Settings from the menu');
    await page.getByText('Check setup').first().waitFor();
    await shot(page, 'settings');
    check(await page.locator('details[data-sec=mcp] summary', { hasText: 'MCP servers' }).isVisible(), 'Settings names MCP servers');
    // Model sizes: real models, each with the efforts it takes.
    const sizes = page.locator('details[data-sec=sizes]');
    check(await sizes.locator('summary').innerText().then((s) => /Model sizes[\s\S]*Haiku 5\.5 · Claude · Sonnet 5\.5 · Claude/.test(s)), 'the sizes name their models');
    await sizes.locator('summary').click();
    const small = sizes.getByLabel('Small model');
    await sizes.getByLabel("Small harness").selectOption("pi");
    await sizes.getByLabel("Small model").locator("option[value='pi:openai/swift']").waitFor({state: "attached"});
    await sizes.getByLabel("Small harness").selectOption("claude");
    check((await small.locator('option').allInnerTexts()).join('|') === 'Haiku 5.5 · Claude|Sonnet 5.5 · Claude|Opus 5.5 · Claude', 'the sizes list real models only');
    check(await sizes.getByLabel('Small effort').locator('option').count() === 6, 'a Claude model offers its effort levels');
    await small.selectOption({ label: 'Opus 5.5 · Claude' });
    await page.locator('.ui-toast', { hasText: 'Small: Opus 5.5' }).waitFor();
    check(/small = "opus"/.test(fs.readFileSync(path.join(ROOT, 'demo/.prism/prism.toml'), 'utf8')), 'the project keeps its own size');
    await shot(page, 'settings-sizes');
    await small.selectOption({ label: 'Haiku 5.5 · Claude' });
    await page.locator('.ui-toast', { hasText: 'Small: Haiku 5.5' }).waitFor();
    await page.locator('details[data-sec=memory] summary').click();
    await page.getByText('No rules yet.').waitFor();
    await page.getByLabel('New rule').fill('we use tabs');
    await page.getByRole('button', { name: 'Keep this rule' }).click();
    const mem = page.locator('details[data-sec=memory]');
    await mem.getByText('we use tabs').waitFor();
    check(await mem.evaluate((d) => d.open), 'the rules section stays open after a change');
    // A rule is changed in place and deleted.
    await mem.getByRole('button', { name: 'Edit rule 1' }).click();
    await mem.getByLabel('Rule 1').fill('we use tabs, never spaces');
    await mem.getByRole('button', { name: 'Save' }).click();
    await mem.getByText('we use tabs, never spaces').waitFor();
    check(fs.readFileSync(path.join(ROOT, 'demo/.prism/memory.md'), 'utf8') === '- we use tabs, never spaces\n', 'the edited rule is the one line in memory.md');
    // Over the size that is sent: refused, in plain words, and nothing changes.
    await page.getByLabel('New rule').fill('x'.repeat(1600));
    await page.getByRole('button', { name: 'Keep this rule' }).click();
    await page.getByText("couldn't be kept as a rule").waitFor();
    check(fs.readFileSync(path.join(ROOT, 'demo/.prism/memory.md'), 'utf8') === '- we use tabs, never spaces\n', 'a rule past the size cap is refused');
    await shot(page, 'settings-memory');
    await mem.getByRole('button', { name: 'Delete rule 1' }).click();
    await page.getByText('No rules yet.').waitFor();
    check(await page.getByText('Show advanced choices').count() === 0, 'no advanced-choices switch');
    await page.locator('details[data-sec=checkup] summary').click();
    await shot(page, 'settings-checkup');
    await page.getByRole('button', { name: 'Dark' }).click();
    await page.waitForFunction(() => getComputedStyle(document.body).backgroundColor !== 'rgb(255, 255, 255)');
    const td = await themeMatches();
    check(td.ok && td.bg !== tl.bg, `theme-color is the page background in dark (${JSON.stringify(td)})`);
    await shot(page, 'settings-dark');
    await openMenu();
    await shot(page, 'menu-dark');
    await menu.locator('.app-navtop', { hasText: 'Home' }).click();
    await demo.waitFor();
    await shot(page, 'dashboard-dark');
    await page.locator('.ui-bottombar').getByRole('button', { name: 'Chat' }).click();
    await log.getByText('echo again').waitFor();
    await shot(page, 'chat-dark');

    // ---- Auto routing: the router rates each message's traits; another model asks first.
    // One step up is enough for a card mid-chat (the default waits for two).
    const stuckToml = path.join(ROOT, 'stuck/.prism/prism.toml');
    fs.writeFileSync(stuckToml, fs.readFileSync(stuckToml, 'utf8').replace(/\njump = 2/, '\njump = 1'));
    check(/\njump = 1/.test(fs.readFileSync(stuckToml, 'utf8')), 'one step is enough in this project');
    await openProject('stuck');
    await page.locator('.ui-bottombar').getByRole('button', { name: 'Chat' }).click();
    await page.getByText('Ask about stuck').waitFor();
    // The conversation carries 30k tokens from its first answer on (under the topic offer).
    fs.writeFileSync(`${D}/ctx`, '30000');
    fs.writeFileSync(`${D}/size`, 'SMALL');
    const auRoutesBefore = Number(fs.existsSync(`${D}/routes`) ? fs.readFileSync(`${D}/routes`, 'utf8') : 0);
    await box.fill('first');
    await enter(box);
    await log.getByText('echo first').waitFor({ timeout: 20000 });
    await page.getByText('Ready', { exact: true }).waitFor();
    check(Number(fs.readFileSync(`${D}/routes`, 'utf8')) === auRoutesBefore + 1, 'Auto asked the router once for the message');
    check(fs.readFileSync(`${D}/route.${auRoutesBefore + 1}`, 'utf8').includes('first'), 'the router saw the message');
    const auStartsAuto = Number(fs.readFileSync(`${D}/starts`, 'utf8'));
    check(/haiku/.test(fs.readFileSync(`${D}/argv.${auStartsAuto}`, 'utf8').split('\0').find((x, i, a) => a[i - 1] === '--model')), 'small runs on the small model');
    fs.writeFileSync(`${D}/size`, 'MEDIUM');
    await box.fill('design the schema');
    await enter(box);
    const auAsk = log.locator('.app-ask').last();
    await auAsk.waitFor({ timeout: 20000 });
    const auAskText = await auAsk.locator('.app-ask-text').innerText();
    check(/^It appears needs have changed and Sonnet 5\.5 is the ideal model\. Loading this conversation costs about \$[\d.]+ extra now \(the cache is warm on Haiku 5\.5\); later turns about \d+x\. Each later turn reads it for about \$[\d.]+ \(now \$[\d.]+\)\.$/.test(auAskText), `the card asks with both costs and the cache state (${auAskText})`);
    check(await auAsk.getByRole('button', { name: 'Switch', exact: true }).isVisible() && await auAsk.getByRole('button', { name: 'Keep Haiku 5.5' }).isVisible(), 'Switch or Keep Haiku 5.5');
    check(Number(fs.readFileSync(`${D}/starts`, 'utf8')) === auStartsAuto, 'nothing is sent before the answer');
    const auAskBox = await auAsk.boundingBox();
    const auCompTop = await page.evaluate(() => document.querySelector('.app-composer').getBoundingClientRect().top);
    check(auAskBox.y + auAskBox.height <= auCompTop + 1, 'the card sits in the conversation, above the message box');
    await shot(page, 'auto-switch-card');
    await auAsk.getByRole('button', { name: 'Switch', exact: true }).click();
    await log.getByText('echo design the schema').waitFor({ timeout: 20000 });
    await page.getByText('Ready', { exact: true }).waitFor();
    const auArgvSw = fs.readFileSync(`${D}/argv.${auStartsAuto + 1}`, 'utf8').split('\0');
    check(/sonnet/.test(auArgvSw[auArgvSw.indexOf('--model') + 1]) && auArgvSw.includes('--resume'), 'Switch restarts on the medium model, same conversation');
    const auLastTag = () => log.locator('.app-msg.assistant').last().locator('.app-model-tag').innerText();
    check(await auLastTag() === 'Sonnet 5.5 · Claude', 'the reply is tagged with the medium model');
    check(await auAsk.locator('button[aria-pressed=true]', { hasText: 'Switch' }).count() === 1 && await auAsk.getByRole('button', { name: /Keep/ }).count() === 0, 'the card keeps the answer');
    await shot(page, 'auto-switched');
    // Small mid-chat: a step down waits for a free point; no card, no restart.
    fs.writeFileSync(`${D}/size`, 'SMALL');
    await box.fill('thanks');
    await enter(box);
    await log.getByText('echo thanks').waitFor({ timeout: 20000 });
    await page.getByText('Ready', { exact: true }).waitFor();
    check(await log.locator('.app-ask').count() === 1, 'going down mid-chat does not ask');
    check(Number(fs.readFileSync(`${D}/starts`, 'utf8')) === auStartsAuto + 1, 'no restart');
    check(await auLastTag() === 'Sonnet 5.5 · Claude', 'the reply is tagged with the model it stayed on');
    await shot(page, 'auto-kept');

    // Under an answer: one compact row, Copy then the model and the cost, close to the text.
    const auFoot = await page.evaluate(() => {
      const a = [...document.querySelectorAll('#transcript .app-msg.assistant')].pop();
      const f = a.querySelector('.app-foot');
      const r = (el) => el.getBoundingClientRect();
      const text = [...a.children].filter((c) => c !== f).pop();
      const mid = (el) => r(el).top + r(el).height / 2;
      // A turn that cost nothing more (a session's split total) shows no amount; an earlier one does.
      return { copy: !!f.querySelector('.app-act'), tag: !!f.querySelector('.app-model-tag'), cost: !!document.querySelector('#transcript .app-msg.assistant .app-foot .app-cost'),
        row: Math.abs(mid(f.querySelector('.app-act')) - mid(f.querySelector('.app-model-tag'))), height: r(f).height,
        gap: r(f).top - r(text).bottom, alone: document.querySelectorAll('#transcript .app-foot.alone').length };
    });
    check(auFoot.copy && auFoot.tag && auFoot.cost && auFoot.row < 3 && auFoot.height <= 30 && auFoot.gap <= 8, `one compact row under the answer (${JSON.stringify(auFoot)})`);
    await shot(page, 'answer-footer');

    // A auNotice from Copy hangs above the message box and never covers the model pill.
    await log.locator('.app-msg.assistant').last().getByRole('button', { name: 'Copy answer' }).click();
    const auNotice = page.locator('.ui-toast', { hasText: /Copied|copy/ }).first();
    await auNotice.waitFor();
    const auNp = await auNotice.evaluate(async (toast) => {
      // The app repositions this notice on each frame as the composer moves.
      await new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
      const r = (s) => document.querySelector(s).getBoundingClientRect();
      return { t: toast.getBoundingClientRect(), box: r('.app-box'), pill: r('#model-chip') };
    });
    check(auNp.t.bottom <= auNp.box.top && auNp.t.bottom <= auNp.pill.top && auNp.t.height <= 28, `the auNotice is small and above the box (${JSON.stringify(auNp)})`);
    await shot(page, 'notice-above-box');
    await auNotice.waitFor({ state: 'detached', timeout: 3500 });

    // Files alone: the person's auBubble shows the thumbnail, never the line for the agent.
    fs.writeFileSync(`${D}/size`, 'MEDIUM');
    await page.locator('#file-input').setInputFiles({ name: 'alone.png', mimeType: 'image/png', buffer: PNG });
    await page.waitForFunction(() => document.querySelector('#attached .app-chip[title="alone.png"]') && !document.querySelector('#attached .up'));
    await page.locator('#file-input').setInputFiles(path.join(__dirname, '../../../prism-core/tests/fixtures/attachments/sheet.pdf'));
    await page.waitForFunction(() => document.querySelector('#attached .app-chip[title="sheet.pdf"]') && !document.querySelector('#attached .up'));
    check(await page.locator('#send').isEnabled(), 'send is enabled with files and no words');
    await enter(box);
    await log.getByText(/without a message/).first().waitFor({ timeout: 20000 });
    await page.getByText('Ready', { exact: true }).waitFor();
    const pdfPrompt = await log.locator('.app-msg.assistant').last().innerText();
    check(pdfPrompt.includes('sheet.pdf') && pdfPrompt.includes("in this chat's document library"), `the backend finds the PDF in the chat's document library (${pdfPrompt.slice(0, 300)})`);
    const auBubble = log.locator('.app-msg.user').last();
    check(await auBubble.locator('img.app-thumb').count() === 1, 'the bubble shows the picture');
    check(await log.locator('.app-msg.user', { hasText: 'The user attached' }).count() === 0 && await log.locator('.app-msg.user', { hasText: 'without a message' }).count() === 0, 'no line for the agent in a bubble');
    await shot(page, 'attach-only');
    await page.reload();
    await log.getByText(/without a message/).first().waitFor({ timeout: 20000 });
    const auAgain = log.locator('.app-msg.user').last();
    await auAgain.locator('img.app-thumb').waitFor();
    await page.waitForFunction(() => [...document.querySelectorAll('#transcript .app-msg.user img.app-thumb')].every((i) => i.complete && i.naturalWidth > 0));
    check(await log.locator('.app-msg.user', { hasText: 'The user attached' }).count() === 0, 'after a reload too: no line for the agent');
    check(await log.locator('.app-msg.user img.app-thumb').count() >= 1, 'after a reload the bubble shows the picture from the project');
    await shot(page, 'attach-only-reload');

    // A big prompt waits for a decision. The same size fits only the continued turn.
    const bigPrompt = JSON.stringify({ type: 'assistant', message: { content: [
      { type: 'tool_use', id: 'read1', name: 'Read', input: { file_path: 'README.md' } },
    ], usage: {
      input_tokens: 1001, cache_read_input_tokens: 98000, cache_creation_input_tokens: 1000,
    } } }) + '\n';
    // Continue sends the stopped request again, behind messages.md's guard_request words.
    const again = 'Check what is already done before continuing this interrupted request. large';
    for (const word of ['large', again]) fs.writeFileSync(`${D}/tools.${word}`, bigPrompt);
    for (const action of ['Continue', 'Stop here']) {
      await box.fill('large');
      await enter(box);
      const guard = log.locator('.app-ask[data-status=needsYou]:not(.done)', { hasText: 'grown very large' });
      await guard.waitFor({ timeout: 20000 });
      check(await log.locator('.app-activity[data-status=running]').count() === 0, 'a stopped turn is no longer running');
      await guard.getByRole('button', { name: action, exact: true }).click({ timeout: 20000 });
      await guard.waitFor({ state: 'detached' });
      if (action === 'Continue') await log.getByText(`done ${again}`).waitFor({ timeout: 20000 });
    }
    check(await log.getByText('done large').count() === 0, 'the size guard stopped both original calls');
    fs.unlinkSync(`${D}/ctx`);
    fs.unlinkSync(`${D}/size`);

    {
    // Plan it with me, in `build`: the interviewer asks, the person answers by number with the
    // suggestions, the plan ends in cards, a card is split, the build runs, a done card is archived.
    const PLAN_Q = 'Stage: areas\\nQ1. Do you want tags?\\nQ2. Do you want search?';
    const PLAN_DRAFT = 'Stage: drafts\\n## Area 1 of 1: Tags\\n[1] A tag is written #word.\\n[2] Tags list in the sidebar. (assumed)\\n[3] Clicking a tag filters the notes. (assumed)';
    const PLAN_DONE = '[ans A1] -> 1\\n[ans A2] -> 2\\n[ans A3] -> 3\\nStage: read-back\\nStage: area-check\\nStage: assumptions\\nDONE\\nReason: every area is covered\\n```json\\n[{\\"id\\":\\"T01\\",\\"title\\":\\"Tags\\",\\"acceptance\\":\\"type #a, see tag a\\",\\"spec\\":\\"tags in the note text\\",\\"lines\\":[1],\\"est_lines\\":40},{\\"id\\":\\"T02\\",\\"title\\":\\"Filter\\",\\"acceptance\\":\\"click a tag\\",\\"spec\\":\\"the filter\\",\\"lines\\":[3],\\"est_lines\\":450}]\\n```';
    const PLAN_PIECES = 'Two pieces.\\n```json\\n[{\\"id\\":\\"X1\\",\\"title\\":\\"Filter list\\",\\"acceptance\\":\\"a\\",\\"lines\\":[3],\\"est_lines\\":200},{\\"id\\":\\"X2\\",\\"title\\":\\"Filter click\\",\\"acceptance\\":\\"b\\",\\"lines\\":[3],\\"est_lines\\":200}]\\n```';
    const reply = (text) => { const k = nextShot(); fs.writeFileSync(`${D}/reply.${k}`, text); return k; };
    await page.goto(url);
    await openProject('build');
    await page.locator('.ui-bottombar').getByRole('button', { name: 'Plan' }).click();
    // A folder with files and no plan: Import app comes first, and there is no New app.
    const imp = page.getByRole('button', { name: 'Import', exact: true });
    await imp.waitFor();
    check(await page.getByRole('button', { name: 'Plan mode: Import app' }).getAttribute('aria-pressed') === 'true', 'Import app is the first choice in a folder with files');
    check(await page.getByRole('button', { name: 'Plan mode: New app' }).count() === 0, 'no New app in a folder with files');
    check(await page.getByText('Prism reads the project and drafts its plan').isVisible(), 'the import says what it does');
    await shot(page, 'import-start');
    const IMPORT_DRAFT = 'Stage: drafts\\nA project that makes a file.\\nSkipped: nothing\\n## Area 1 of 1: Files\\n[1] The project makes a file.\\n[2] Built: the check looks for the file\\n[3] To do: a readme (TODO)\\nDONE\\nReason: drafted\\n```json\\n[{\\"id\\":\\"T01\\",\\"title\\":\\"Check for the file\\",\\"done\\":true,\\"lines\\":[2,1]},{\\"id\\":\\"T02\\",\\"title\\":\\"Write a readme\\",\\"acceptance\\":\\"open README.md, see what it does\\",\\"lines\\":[3],\\"est_lines\\":20}]\\n```';
    let ki = reply(IMPORT_DRAFT);
    // A planning document: a file of the project, named in the import's own field.
    fs.mkdirSync(path.join(ROOT, 'build', 'docs'), { recursive: true });
    fs.writeFileSync(path.join(ROOT, 'build', 'docs', 'ROADMAP.md'), '# Roadmap\nship a readme\n');
    await page.getByRole('textbox', { name: 'Planning document' }).fill('docs/ROADMAP.md');
    await imp.click();
    const accept = page.locator('#plan-accept');
    await accept.waitFor({ timeout: 20000 });
    const ip = fs.readFileSync(`${D}/prompt.${ki}`, 'utf8');
    check(fs.readFileSync(`${D}/oargv.${ki}`, 'utf8').includes('files.txt'), 'the import names the file list Prism made');
    check(ip.includes('Import this project'), `the import starts with its note (${ip.slice(0, 80)})`);
    check(fs.readFileSync(`${D}/oargv.${ki}`, 'utf8').includes('Planning documents the person added'), 'the import names the planning document');
    const planDirs = fs.readdirSync(path.join(ROOT, 'build', '.prism', 'plans'));
    check(planDirs.some((d) => fs.existsSync(path.join(ROOT, 'build', '.prism', 'plans', d, 'import', 'docs', 'ROADMAP.md'))), 'the planning document is copied for the agent');
    check(await page.getByText('Draft: 1 built, 1 to do').isVisible(), 'the draft counts built and to-do cards');
    check(!fs.existsSync(path.join(ROOT, 'build', 'plan', 'tickets.json')), 'nothing is saved before the person accepts');
    await shot(page, 'import-draft');
    await accept.click();
    await page.getByText('Plan done', { exact: true }).waitFor({ timeout: 20000 });
    check(fs.existsSync(path.join(ROOT, 'build', 'plan', 'tickets.json')), 'accepting saves the cards');
    await shot(page, 'import-accepted');
    // The Board: the import's cards by stage; on a phone held upright one column at a time.
    await page.getByRole('button', { name: 'Open the Board' }).click();
    const cols = page.locator('#board-cols');
    await cols.waitFor();
    await page.locator('[data-col="done"]').getByRole('button', { name: /^Card T01 Check for the file/ }).waitFor();
    check(await page.locator('[data-col="todo"]').getByRole('button', { name: /^Card T02 Write a readme/ }).count() === 1, 'a to-do card is in To do');
    const tabsShown = await page.locator('.app-board-tabs').isVisible();
    const oneCol = await cols.evaluate((el) => { const w = el.clientWidth; return [...el.querySelectorAll('.app-board-col')].every((c) => Math.abs(c.getBoundingClientRect().width - w) < 2); });
    check(tabsShown && oneCol, `phone portrait: column tabs, one column at a time (${tabsShown}, ${oneCol})`);
    check(await page.getByRole('tab', { name: 'To do, 1 card' }).getAttribute('aria-selected') === 'true', 'the first tab is To do with its count');
    await shot(page, 'board-phone');
    // A sideways scroll that starts on a card moves the strip: the card list must not keep it.
    const cardBox = await page.locator('[data-col="todo"] .app-bcard').first().boundingBox();
    await page.mouse.move(cardBox.x + 40, cardBox.y + 10);
    await page.mouse.wheel(300, 0);
    await page.waitForFunction(() => document.querySelector('#board-cols').scrollLeft > 0, null, { timeout: 5000 }).catch(() => {});
    check(await cols.evaluate((el) => el.scrollLeft > 0), 'a sideways scroll that starts on a card moves to the next column');
    await cols.evaluate((el) => { el.scrollLeft = el.clientWidth * 5; });
    await page.waitForFunction(() => document.querySelectorAll('.app-board-tab')[5].getAttribute('aria-selected') === 'true');
    check(true, 'a swipe to the last column selects its tab (Done)');
    await page.getByRole('tab', { name: /^Planned/ }).click();
    await page.waitForFunction(() => Math.round(document.querySelector('#board-cols').scrollLeft / document.querySelector('#board-cols').clientWidth) === 1);
    check(true, 'a column tab scrolls to its column');
    await shot(page, 'board-phone-tab');
    await page.getByRole('tab', { name: /^Done/ }).click();
    await page.waitForFunction(() => Math.round(document.querySelector('#board-cols').scrollLeft / document.querySelector('#board-cols').clientWidth) === 5);
    await page.locator('[data-col="done"]').getByRole('button', { name: /^Card T01/ }).click();
    const bc = page.locator('#board-card');
    await bc.getByText('Built before the import.').waitFor();
    check(await bc.getByRole('button', { name: 'Open in the plan' }).isVisible(), 'a card opens its details with its actions');
    await shot(page, 'board-card');
    await bc.getByRole('button', { name: 'Close' }).click();
    await page.setViewportSize({ width: 844, height: 390 });
    const several = await cols.evaluate((el) => { const r = el.getBoundingClientRect(); return [...el.querySelectorAll('.app-board-col')].filter((c) => { const b = c.getBoundingClientRect(); return b.left >= r.left - 1 && b.right <= r.right + 1; }).length; });
    check(several >= 2 && several < 6 && !(await page.locator('.app-board-tabs').isVisible()), `phone landscape: several columns, no tabs (${several})`);
    await shot(page, 'board-landscape');
    await page.setViewportSize({ width: 390, height: 664 });
    // With a plan, the choices are a feature or a fix; a new app would be an app-sized feature.
    await page.locator('.ui-bottombar').getByRole('button', { name: 'Plan' }).click();
    await page.getByRole('button', { name: 'Save and leave' }).click();
    const go = page.getByRole('button', { name: 'Start planning' });
    await go.waitFor();
    check(await page.getByRole('button', { name: 'Plan mode: Add a feature' }).getAttribute('aria-pressed') === 'true', 'with a plan, Add a feature comes first');
    check(await page.getByRole('button', { name: 'Plan mode: New app' }).count() === 0, 'no New app once there is a plan');
    check(await page.locator('#plan-app').isVisible(), 'an app-sized feature can be chosen');
    await page.getByRole('button', { name: 'Plan depth: Quick' }).click();
    // The interviewer: real model names, saved for the project.
    await page.getByRole('button', { name: /^Interviewer model and effort: Same as chat/ }).click();
    const iv = page.locator('#interviewer-sheet');
    await iv.getByRole('menuitemradio', { name: /Same as chat/ }).first().waitFor();
    check(await iv.getByRole('menuitemradio', { name: 'Opus 5.5' }).isVisible(), 'the interviewer picker names real models');
    await shot(page, 'plan-interviewer');
    await iv.getByRole('menuitemradio', { name: 'Opus 5.5' }).click();
    await iv.getByRole('menuitemradio', { name: 'Opus 5.5', checked: true }).waitFor();
    await iv.getByRole('button', { name: 'Done' }).click();
    await page.getByRole('button', { name: /^Interviewer model and effort: Opus 5\.5/ }).waitFor();
    await page.getByRole('textbox', { name: 'Which feature should it get' }).fill('a notes app');
    await shot(page, 'plan-start');
    let k = reply(PLAN_Q);
    await enter(page.getByRole('textbox', { name: 'Which feature should it get' }));
    await page.getByText('Q1. Do you want tags?').waitFor({ timeout: 20000 });
    check(fs.readFileSync(`${D}/prompt.${k}`, 'utf8').includes('a notes app'), 'the idea went to the interviewer');
    const ans = page.getByRole('textbox', { name: 'Your answer' });
    await ans.waitFor();
    await shot(page, 'plan-questions');
    // Type-ahead: the next open number on an empty line, then Confirm / Agent's call / Manual.
    await ans.focus();
    const ta = page.locator('#plan-ta');
    await ta.getByRole('option', { name: 'Suggestion 1.' }).waitFor();
    await ans.press('Tab');
    await ta.getByRole('option', { name: 'Suggestion Confirm' }).waitFor();
    await page.locator('.app-answering', { hasText: 'Answering question 1' }).waitFor();
    await shot(page, 'plan-typeahead');
    await ans.press('Tab');
    check(await ans.inputValue() === '1. Confirm\n2. ', `a suggestion takes the reply and starts the next number (${JSON.stringify(await ans.inputValue())})`);
    await ans.pressSequentially('yes, search too');
    k = reply(PLAN_DRAFT);
    await enter(ans);
    // Four seconds to take it back.
    await page.getByText(/^Sending in \d s$/).waitFor();
    await shot(page, 'plan-undo');
    await page.getByRole('button', { name: 'Undo' }).click();
    check(await ans.inputValue() === '1. Confirm\n2. yes, search too', 'Undo puts the answer back');
    await enter(ans);
    await page.getByText('A tag is written #word.').waitFor({ timeout: 20000 });
    check(fs.readFileSync(`${D}/prompt.${k}`, 'utf8').includes('Q1: ok\nQ2: yes, search too'), 'the answers went by number');
    check(await page.locator('.app-planline', { hasText: 'Tags list in the sidebar' }).getByText('assumed').isVisible(), 'an assumed line is marked');
    await shot(page, 'plan-draft');
    await page.getByRole('button', { name: 'Confirm line 1' }).click();
    await page.locator('#pline-1').getByText('✓ confirmed').waitFor();
    await page.getByRole('button', { name: 'Confirm all open lines' }).click();
    await page.getByText(/3 answers ready to send/).waitFor();
    await shot(page, 'plan-confirmed');
    reply(PLAN_DONE);
    await enter(ans);
    await page.getByText('Plan done', { exact: true }).waitFor({ timeout: 20000 });
    const cardsArea = page.locator('#plan-scroll');
    await cardsArea.getByRole('button', { name: 'Card T01 Tags' }).waitFor();
    check(await cardsArea.locator('.app-cardrow').count() === 2, 'two cards from the plan');
    await shot(page, 'plan-done-cards');
    await cardsArea.getByRole('button', { name: 'Card T01 Tags' }).click();
    await cardsArea.getByText('type #a, see tag a').waitFor();
    await shot(page, 'plan-card-open');
    // One header, not two: the idea is the app bar's title, and the page has no second title.
    const planHeads = await page.evaluate(() => ({ crumb: document.querySelector('#crumbs .app-crumb').textContent, sub: document.querySelector('#crumbs .app-crumb-sub').textContent, idea: document.querySelectorAll('#view-plan .app-planidea').length }));
    check(planHeads.crumb === 'a notes app' && planHeads.sub.startsWith('Plan') && planHeads.idea === 0, `the plan's title is in the app bar only (${JSON.stringify(planHeads)})`);
    // Split the big card, from its sheet; the plan changes only once the pieces are agreed.
    reply(PLAN_PIECES);
    await cardsArea.getByRole('button', { name: 'Card actions T02' }).click();
    const cm = page.locator('#card-menu');
    await cm.getByRole('menuitem', { name: 'Split' }).waitFor();
    check(await cm.getByRole('menuitem', { name: 'Edit' }).isEnabled(), 'a card that has not started can be edited');
    await shot(page, 'plan-card-sheet');
    await cm.getByRole('menuitem', { name: 'Split' }).click();
    const ps = page.locator('#propose-sheet');
    await ps.getByText('Piece: Filter list').waitFor({ timeout: 20000 });
    await shot(page, 'plan-split');
    await ps.getByRole('button', { name: 'Split into these pieces' }).click();
    await cardsArea.getByRole('button', { name: /^Card T0\d Filter click$/ }).waitFor();
    check(await cardsArea.locator('.app-cardrow').count() === 3, 'the big card is two pieces now');
    // The build: every card's run makes the file the check wants.
    const k0 = nextShot();
    // The first card (Set up the tests) writes the project's check, which counts one test.
    fs.writeFileSync(`${D}/hook.${k0}`, `touch built; printf '%s\\n' 'test -f built || exit 1' '[ -n "$PRISM_TESTS" ] && echo "{\\"ran\\": 1, \\"skipped\\": 0}" > "$PRISM_TESTS"' 'exit 0' > prism-check.sh`);
    for (let i = 0; i < 40; i++) fs.writeFileSync(`${D}/reply.${k0 + i}`, 'SIGNAL: done made it');
    // The planning document is not committed: Build stops before anything starts, names it, and
    // "Commit my changes first" commits exactly the files shown, then the build starts.
    {
      const { execFileSync: ex } = require('child_process');
      const bdir = path.join(ROOT, 'build');
      const head = ex('git', ['rev-parse', 'HEAD'], { cwd: bdir }).toString().trim();
      const dirty = ex('git', ['status', '--porcelain', '--untracked-files=all'], { cwd: bdir }).toString().split('\n')
        .filter(Boolean).map((l) => l.slice(3)).filter((f) => !/^(\.prism|plan)(\/|$)/.test(f)).sort();
      check(dirty.includes('docs/ROADMAP.md'), `the project has an uncommitted file (${dirty})`);
      await page.getByRole('button', { name: 'Build', exact: true }).click();
      const card = page.getByRole('group', { name: 'Commit your changes first' });
      await card.waitFor({ timeout: 20000 });
      check(await card.getByText('The build did not start').isVisible(), 'the card says the build did not start');
      const listed = await card.locator('li').allInnerTexts();
      check(JSON.stringify(listed) === JSON.stringify(dirty), `the card lists the uncommitted files (${listed})`);
      check(nextShot() === k0 && ex('git', ['rev-parse', 'HEAD'], { cwd: bdir }).toString().trim() === head && !ex('git', ['branch'], { cwd: bdir }).toString().includes('prism/'), 'no card ran and git is untouched');
      await shot(page, 'plan-commit-first');
      await card.getByRole('button', { name: 'Commit and build' }).click();
      await card.waitFor({ state: 'detached', timeout: 20000 });
      const mine = ex('git', ['log', '--format=%s', '-1', head + '..HEAD', '--', 'docs/ROADMAP.md'], { cwd: bdir }).toString().trim();
      check(/^Changes to /.test(mine), `the person's files are their own commit (${mine})`);
    }
    await page.locator('.app-buildbar').getByText(/Building: \d of \d cards done|The build is/).first().waitFor({ timeout: 20000 });
    await shot(page, 'plan-building');
    await page.locator('.app-plannotice').waitFor({ timeout: 90000 });
    const notice = await page.locator('.app-plannotice').innerText();
    console.log('build ended:', notice);
    check(notice.includes('every card is done'), 'the build finished card by card');
    await shot(page, 'plan-built');
    await cardsArea.getByRole('button', { name: 'Card actions T01' }).click();
    await cm.getByRole('menuitem', { name: 'Archive' }).click();
    await cardsArea.getByRole('button', { name: 'Card T01 Tags' }).waitFor({ state: 'detached' });
    await page.getByRole('button', { name: 'Show archived' }).waitFor();
    await shot(page, 'plan-archived');
    // Leave and come back: the plan is in Earlier plans and resumes.
    await page.getByRole('button', { name: 'Save and leave' }).click();
    await page.getByRole('button', { name: /^Resume a notes app/ }).click();
    await page.getByText('Plan done', { exact: true }).waitFor();
    // The board has both groups now; the built feature cards are in Done.
    await page.getByRole('button', { name: 'Open the Board' }).click();
    await page.getByRole('button', { name: /^Group Feature: a notes app/ }).waitFor();
    await page.getByRole('button', { name: /^Group Feature: a notes app/ }).click();
    await page.locator('[data-col="done"]').getByRole('button', { name: /^Card T0\d Filter click/ }).waitFor();
    check(await page.locator('[data-col="todo"] .app-bcard').count() === 0, 'every card of the built feature is done');
    await shot(page, 'board-feature-built');
    // Edit and Move work on a card that is done, not only on one that never started.
    {
      const doneCol = page.locator('[data-col="done"]');
      await doneCol.getByRole('button', { name: /^Card T0\d Filter click/ }).first().click();
      const bd = page.locator('#board-card');
      await bd.waitFor();
      check(await bd.getByRole('button', { name: 'Edit', exact: true }).isEnabled(), 'Edit works on a done card on the Board');
      const up = await bd.getByRole('button', { name: 'Move up' }).isEnabled();
      const down = await bd.getByRole('button', { name: 'Move down' }).isEnabled();
      check(up || down, 'Move works on a done card on the Board');
      const heading = await bd.locator('.ui-sheet-title, h2, h3').first().innerText().catch(() => '');
      const cardId = (heading.match(/T\d+/) || [])[0] || (await bd.innerText()).match(/T\d+/)[0];
      await bd.getByRole('button', { name: 'Edit', exact: true }).click();
      const be = page.locator('#board-edit');
      await be.getByLabel('Title').fill('Filter list renamed');
      await be.getByRole('button', { name: 'Save changes' }).click();
      await be.waitFor({ state: 'detached' });
      await doneCol.getByRole('button', { name: new RegExp(`^Card ${cardId} Filter list renamed`) }).click();
      await bd.getByRole('button', { name: up ? 'Move up' : 'Move down' }).click();
      await page.locator('[data-col="todo"]').getByRole('button', { name: new RegExp(`^Card ${cardId} Filter list renamed`) }).waitFor({ timeout: 10000 });
      check(true, 'moving a done card puts it back in To do');
    }

    // A model of your own run by pi: its real id, pi's thinking levels, and the level reaches pi.
    await openProject('other');
    await tab('Chat');
    await page.evaluate(() => newChat());
    await page.getByText('Ask about other').waitFor();
    await chip.click();
    await msheet.waitFor();
    await msheet.getByLabel("Harness", { exact: true }).selectOption("pi");
    const own = msheet.getByRole('menuitemradio', { name: /qwen4/ });
    check(await own.count() === 1 && (await own.innerText()).includes('qwen4-35b-a3b'), 'a model of your own shows its real model id');
    await own.click();
    await msheet.getByText('Thinking', { exact: true }).waitFor();
    const levels = (await msheet.getByRole('menuitemradio').allInnerTexts()).map((t) => t.replace('✓', '').trim());
    const want = ['Off', 'Minimal', 'Low', 'Medium', 'High', 'Extra high', 'Maximum'];
    check(want.every((w) => levels.includes(w)), `pi's thinking levels are offered (${levels})`);
    await msheet.getByRole('menuitemradio', { name: 'Minimal', exact: true }).click();
    await shot(page, 'model-sheet-pi');
    await msheet.getByRole('button', { name: 'Done' }).click();
    check(/Minimal/.test(await chip.innerText()), `the chip shows the thinking level (${await chip.innerText()})`);
    await page.locator('#file-input').setInputFiles(path.join(__dirname, '../../../prism-core/tests/fixtures/attachments/sheet.pdf'));
    await page.waitForFunction(() => document.querySelector('#attached .app-chip[title="sheet.pdf"]') && !document.querySelector('#attached .up'));
    await box.fill('think');
    await enter(box);
    await log.getByText('pi says hi').waitFor({ timeout: 20000 });
    const otherDir = path.join(ROOT, 'other');
    const pn = Number(fs.readFileSync(path.join(otherDir, '.prism/tmp/.pi-n'), 'utf8'));
    const piArgv = fs.readFileSync(path.join(otherDir, `.prism/tmp/.pi-argv.${pn}`), 'utf8').split('\0');
    const searchHit = fs.readFileSync(path.join(otherDir, `.prism/tmp/.pi-search.${pn}`), 'utf8');
    check(/^p1  doc 1 sheet\.pdf/.test(searchHit) && searchHit.includes('Datasheet'), `pi can search the chat's documents offline (${searchHit})`);
    check(piArgv[piArgv.indexOf('--thinking') + 1] === 'minimal', `the chosen level reaches pi (${piArgv.join(' ')})`);
    check(piArgv.includes('--model') && !piArgv.includes('--effort'), 'pi gets its model and no Claude effort flag');
    await log.locator('.app-model-tag', { hasText: 'qwen4-35b-a3b' }).first().waitFor({ timeout: 10000 });
    check(true, 'the reply names the real model id');
    await shot(page, 'chat-pi');

    // Reopen that chat from the menu after its holder died, on a page that has no memory of the
    // choice: the picker shows the model it was pinned to, and a new pick is followed.
    const holderId = await page.evaluate(() => chat.id);
    const hdir = path.join(ROOT, 'other/.prism/runs/live', holderId);
    const hstate = JSON.parse(fs.readFileSync(path.join(hdir, 'state.json'), 'utf8'));
    check(hstate.pin === 'qwen4', `the holder keeps the pinned entry (${hstate.pin})`);
    try { process.kill(hstate.pid, 'SIGKILL'); } catch (e) {}
    await page.waitForTimeout(500);
    hstate.heartbeat = 0;
    fs.writeFileSync(path.join(hdir, 'state.json'), JSON.stringify(hstate));
    await page.evaluate(() => localStorage.removeItem(pickKey()));
    await page.reload();
    await openProject('demo');
    await openProject('other');
    await openMenu();
    await menu.locator('.app-navchat', { hasText: /^think/ }).first().click();
    await chip.filter({ hasText: /qwen4/ }).waitFor({ timeout: 10000 }).catch(() => {});
    check(/qwen4/.test(await chip.innerText()), `a reopened chat's picker shows its pinned entry (${await chip.innerText()})`);
    await shot(page, 'chat-pinned-picker');
    await chip.click();
    await msheet.waitFor();
    await msheet.getByRole('menuitemradio', { name: /^Auto/ }).first().click();
    await msheet.getByRole('button', { name: 'Done' }).click();
    check(/Auto/.test(await chip.innerText()), `the picker follows a new pick (${await chip.innerText()})`);

    // Model choices and messages apply in the order they were made, also when they wait for the
    // link: a message typed on Auto, then pi picked, then a message for pi.
    await page.waitForFunction(() => chat.id && chat.attached && !chat.outbox.length, null, { timeout: 20000 });
    const piCalls = () => Number(fs.readFileSync(path.join(otherDir, '.prism/tmp/.pi-n'), 'utf8'));
    const piBefore = piCalls();
    await linkDown();
    await page.getByText('Reconnecting…').waitFor();
    await box.fill('before the switch');
    await enter(box);
    await chip.click();
    await msheet.waitFor();
    await msheet.getByLabel("Harness", { exact: true }).selectOption("pi");
    await msheet.getByRole('menuitemradio', { name: /qwen4/ }).click();
    await msheet.getByRole('button', { name: 'Done' }).click();
    await box.fill('after the switch');
    await enter(box);
    check(await page.evaluate(() => chat.outbox.length) === 3, 'the messages and the choice wait for the link, in order');
    await linkUp();
    // On Claude (a new conversation there after pi, so its answer starts with a pointer line).
    await log.locator('.app-msg.assistant', { hasText: /echo [\s\S]*before the switch/ }).first().waitFor({ timeout: 20000 });
    for (let i = 0; i < 80 && piCalls() === piBefore; i++) await page.waitForTimeout(250);
    check(piCalls() === piBefore + 1, 'the message after the choice ran on pi');
    await page.waitForFunction(() => !chat.outbox.length && !chat.busy, null, { timeout: 20000 });
    check(await log.locator('.app-msg.assistant', { hasText: /echo [\s\S]*after the switch/ }).count() === 0, 'and only there');

    // A choice the chat's session refuses: the picker says so in red and goes back to what the
    // chat runs on; the conversation says so too, in plain words.
    const shown = await chip.innerText();
    await page.evaluate(() => setPick({ model: 'qwen4', effort: 'loud' }));
    await page.locator('#model-chip.failed').waitFor({ timeout: 10000 });
    await log.locator('.app-note.error', { hasText: 'The model was not changed' }).waitFor();
    check(await chip.innerText() === shown, `the picker shows what the chat runs on (${await chip.innerText()})`);
    check((await chip.getAttribute('aria-label')).startsWith('Model not changed'), 'the picker says the choice was not taken');
    await shot(page, 'model-change-refused');
    await chip.click();
    await msheet.waitFor();
    await msheet.getByRole('menuitemradio', { name: /^Auto/ }).first().click();
    await msheet.getByRole('button', { name: 'Done' }).click();
    await page.waitForFunction(() => !document.querySelector('#model-chip.failed') && !chat.outbox.length, null, { timeout: 10000 });
    check(true, 'a choice that is taken clears the red');

    // Add a project: a folder in the home folder, set up, planned, and in the menu's tree.
    await openMenu();
    await menu.locator('.app-navtop', { hasText: 'Add a project' }).click();
    const ap = page.locator('#add-project');
    await ap.getByRole('button', { name: 'Folder shop' }).waitFor();
    // The sheet fits: only the folder list scrolls; the path field and the buttons stay in view.
    const fits = async () => ap.evaluate((d) => {
      const vh = innerHeight;
      const r = (e) => e.getBoundingClientRect();
      const field = r(d.querySelector('input[aria-label="Folder path"]'));
      const foot = r(d.querySelector('.ui-dialog-foot'));
      const body = d.querySelector('.ui-dialog-body');
      return { vh, field: [field.top, field.bottom], foot: [foot.top, foot.bottom], ok: field.top >= 0 && field.bottom <= vh && foot.bottom <= vh && field.bottom <= foot.top + 1,
        still: d.scrollHeight <= d.clientHeight + 1 && body.scrollHeight <= body.clientHeight + 1, list: getComputedStyle(d.querySelector('.app-folderlist')).overflowY };
    });
    const f1 = await fits();
    check(f1.ok && f1.still && f1.list === 'auto', `the path field and buttons are in view; only the list scrolls (${JSON.stringify(f1)})`);
    await page.setViewportSize({ width: 390, height: 500 });
    const f2 = await fits();
    check(f2.ok && f2.still, `still in view on a short screen (${JSON.stringify(f2)})`);
    await page.setViewportSize({ width: 390, height: 664 });
    check(await ap.getByRole('button', { name: /^Folder \./ }).count() === 0, 'hidden folders are not listed');
    await shot(page, 'add-project-home');
    // Likely projects and a clone address, folded to one row when nothing new was found.
    await ap.locator('.app-likelysum').click();
    await ap.getByRole('textbox', { name: 'Git address to clone' }).fill('file:///etc');
    await ap.getByRole('button', { name: 'Clone' }).click();
    await page.getByText('that is not a git address').waitFor();
    check(true, 'a clone address that is not https, ssh or git@ is refused in plain words');
    await shot(page, 'add-project-clone');
    await ap.locator('.app-likelysum').click();
    await ap.getByRole('button', { name: 'Folder shop' }).click();
    await ap.getByRole('button', { name: 'Add this folder: shop' }).waitFor();
    await ap.getByRole('button', { name: 'Add this folder: shop' }).click();
    // Added and set up at once: no sheet, the chat opens.
    await page.waitForFunction(() => app.project.endsWith('/shop') && app.tab === 'chat' && !document.querySelector('#add-project'));
    check(await page.locator('#setup-sheet').count() === 0, 'adding a folder asks nothing');
    check(fs.existsSync(path.join(process.env.WEB_HOME, 'shop', '.prism', '.gitignore')), 'the folder is set up');
    await shot(page, 'add-project-setup');
    await page.locator('[data-tab="plan"]:visible').first().click();
    await page.getByRole('button', { name: 'Plan mode: Add a feature' }).waitFor();
    // An empty folder: New app; a feature or a fix is greyed out and says why.
    check(await page.getByRole('button', { name: 'Plan mode: New app' }).getAttribute('aria-pressed') === 'true', 'an empty folder starts with New app');
    check(await page.getByRole('button', { name: 'Plan mode: Add a feature' }).getAttribute('aria-disabled') === 'true', 'Add a feature is greyed out in an empty folder');
    check(await page.getByText('Fix a bug is greyed out: This folder is empty').isVisible(), 'the greyed-out choice says why');
    check((await crumbs.innerText()).includes('shop'), `the new project is open (${await crumbs.innerText()} · ${await page.evaluate(() => app.project)})`);
    await shot(page, 'add-project-plan');
    await openMenu();
    await menu.locator('.app-navproject', { hasText: /^shop$/ }).waitFor();
    await shot(page, 'add-project-tree');
    await menu.locator('.app-navtop', { hasText: 'Home' }).click();
    await page.getByRole('button', { name: 'Project actions shop' }).click();
    await page.locator('#project-menu').getByRole('menuitem', { name: 'Remove from the list' }).click();
    check(await page.locator('#remove-project').getByRole('radio', { name: /Leave the folder as it is/ }).isChecked(), 'the remove dialog leaves the folder by default');
    await page.locator('#remove-project').getByRole('button', { name: 'Remove', exact: true }).click();
    await page.getByRole('button', { name: /^Open project shop/ }).waitFor({ state: 'detached' });
    check(fs.existsSync(path.join(process.env.WEB_HOME, 'shop', '.prism')), 'removing keeps the folder');
    await shot(page, 'project-removed');

    }
    // Desktop width: the tabs move to the top bar.
    const wide = await browser.newContext({ viewport: { width: 1280, height: 800 }, colorScheme: 'light' });
    const dp = await wide.newPage();
    await dp.goto(url);
    await dp.getByRole('button', { name: /^Open project demo/ }).waitFor();
    check(await dp.locator('.ui-appbar').getByRole('button', { name: 'Chat' }).isVisible(), 'desktop shows tabs in the top bar');
    await shot(dp, 'desktop-dashboard');
    await dp.getByRole('button', { name: /^Open project demo/ }).click();
    await dp.getByRole('log', { name: 'Conversation' }).getByText('echo again').waitFor({ timeout: 20000 });
    await shot(dp, 'desktop-chat');
    await dp.getByRole('button', { name: /^Open project build/ }).count();
    await dp.evaluate(() => { setProject(app.projects.find((p) => p.name === 'build').path); show('board'); });
    await dp.locator('#board-cols').waitFor();
    const allCols = await dp.locator('#board-cols').evaluate((el) => { const r = el.getBoundingClientRect(); return [...el.querySelectorAll('.app-board-col')].filter((c) => { const b = c.getBoundingClientRect(); return b.width > 100 && b.left >= r.left - 1 && b.right <= r.right + 1; }).length; });
    check(allCols === 6, `desktop: all six columns (${allCols})`);
    await shot(dp, 'desktop-board');

    // A long chat opens at its latest message; a round button jumps back to it.
    const sctx = await browser.newContext({ ...devices['iPhone 13'], colorScheme: 'light' });
    const sp = await sctx.newPage();
    await sp.goto(url);
    await sp.getByRole('button', { name: /^Open project demo/ }).click();
    const sbox = sp.getByRole('textbox', { name: 'Message' });
    await sbox.waitFor();
    await require('./scroll-checks.cjs').scrollChecks(sp, async (text) => { await sbox.fill(text); await enter(sbox); }, check, (name) => shot(sp, name));
    await require('./scroll-checks.cjs').popinChecks(sp, check);
    console.log('web e2e passed');
  } catch (e) {
    console.error(e);
    try { console.error('PAGE:', await page.locator('#main').innerText(), await page.evaluate(() => JSON.stringify(runs.result))); } catch (x) { /* no page */ }
    process.exitCode = 1;
  } finally {
    await browser.close();
    await stop();
  }
})();
