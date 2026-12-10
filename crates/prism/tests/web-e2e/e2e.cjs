// The phone-size end-to-end run of `prism web` (see run.sh, which sets up the fake claude and the
// environment). Starts the server, drives the page like a person on an iPhone, restarts the
// server mid-conversation, and saves a screenshot per step to $WEB_SHOTS.
const { webkit, chromium, devices } = require('playwright');
const { spawn } = require('child_process');
const path = require('path');

const BIN = process.env.PRISM_BIN;
const ROOT = process.env.WEB_ROOT;
const SHOTS = process.env.WEB_SHOTS;
let server = null;

function start(port) {
  return new Promise((resolve, reject) => {
    const p = spawn(BIN, ['web', '--listen', `127.0.0.1:${port}`, '--root', ROOT], { stdio: ['ignore', 'pipe', 'inherit'] });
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

(async () => {
  const kind = process.env.WEB_BROWSER === 'webkit' ? webkit : chromium;
  const browser = await kind.launch();
  const port = await start(0);
  const url = `http://127.0.0.1:${port}/`;
  try {
    const ctx = await browser.newContext({ ...devices['iPhone 13'], colorScheme: 'light' });
    const page = await ctx.newPage();
    page.on('pageerror', (e) => { console.error('page error', e); process.exitCode = 1; });
    await page.goto(url);

    // Dashboard: one card per project, the bottom tab bar.
    const demo = page.getByRole('button', { name: /^Open project demo/ });
    await demo.waitFor();
    await page.getByRole('button', { name: /^Open project other/ }).waitFor();
    check(await page.getByRole('button', { name: 'Idle 2' }).isVisible(), 'filter chips count the projects');
    for (const t of ['Home', 'Chat', 'Runs', 'Settings', 'Plan']) {
      check(await page.locator('.ui-bottombar').getByRole('button', { name: t }).isVisible(), `bottom tab ${t}`);
    }
    await shot(page, 'dashboard');

    // Open the project: the chat, empty, with the message box.
    await demo.click();
    const box = page.getByRole('textbox', { name: 'Message' });
    await box.waitFor();
    await page.getByText('Ask Claude about demo').waitFor();
    check(await page.locator('#project').inputValue() !== '', 'the picker shows the open project');
    await shot(page, 'chat-empty');

    // Enter sends; the reply streams in.
    await box.fill('hello');
    await box.press('Enter');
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

    // A tool call shows as one collapsed line; a message typed meanwhile is queued.
    await box.fill('slow');
    await box.press('Enter');
    const tool = log.locator('details.app-tool');
    await tool.waitFor();
    check(!(await tool.evaluate((d) => d.open)), 'the tool call starts collapsed');
    check((await tool.locator('summary').innerText()).includes('Bash'), 'the tool line names the tool');
    await page.getByRole('button', { name: 'Stop' }).waitFor();
    await box.fill('more');
    await box.press('Enter');
    await page.getByText('Queued – read at the next step').waitFor();
    await shot(page, 'chat-working');
    await log.getByText('handled slow and more').waitFor({ timeout: 20000 });
    await page.getByText('Ready', { exact: true }).waitFor();
    await shot(page, 'chat-tool-done');

    // The server restarts on the same address: the page reconnects and goes on.
    await stop();
    await page.getByText('Reconnecting…').waitFor();
    await shot(page, 'reconnecting');
    await start(port);
    await page.locator('#link:empty').waitFor({ state: 'attached', timeout: 20000 });
    await box.fill('again');
    await box.press('Enter');
    await log.getByText('echo again').waitFor({ timeout: 20000 });
    check(await log.getByText('echo hello').count() === 1, 'nothing was replayed twice after the restart');
    await shot(page, 'after-restart');

    // A reload comes back to the same project and conversation.
    await page.reload();
    await log.getByText('echo again').waitFor({ timeout: 20000 });
    check(await log.getByText('echo hello').count() === 1, 'the reload shows the conversation once');

    // The picker switches project; coming back shows the conversation again.
    const pick = page.getByRole('combobox', { name: 'Project' });
    await pick.selectOption({ label: 'other' });
    await page.getByText('Ask Claude about other').waitFor();
    await pick.selectOption({ label: 'demo' });
    await log.getByText('echo again').waitFor({ timeout: 20000 });
    check(await log.getByText('echo hello').count() === 1, 'switching back shows the conversation once');

    // Placeholders, then the theme setting.
    await page.locator('.ui-bottombar').getByRole('button', { name: 'Runs' }).click();
    await page.getByText('Coming soon', { exact: false }).first().waitFor();
    await shot(page, 'runs-soon');
    await page.locator('.ui-bottombar').getByRole('button', { name: 'Settings' }).click();
    await page.getByRole('button', { name: 'Dark' }).click();
    await shot(page, 'settings-dark');
    await page.locator('.ui-bottombar').getByRole('button', { name: 'Home' }).click();
    await demo.waitFor();
    await shot(page, 'dashboard-dark');
    await page.locator('.ui-bottombar').getByRole('button', { name: 'Chat' }).click();
    await log.getByText('echo again').waitFor();
    await shot(page, 'chat-dark');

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
    console.log('web e2e passed');
  } catch (e) {
    console.error(e);
    process.exitCode = 1;
  } finally {
    await browser.close();
    await stop();
  }
})();
