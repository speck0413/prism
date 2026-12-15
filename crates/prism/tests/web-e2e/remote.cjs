// Settings > Remote access and the pairing page, at phone size (see run.sh: a fake `tailscale`
// and a fake password prompt; nothing real is escalated or published). Starts `prism web start`
// By IP on loopback, pairs the phone with the code it prints, then drives the section: a new code,
// controlling this computer from another one (ssh and Tailscale SSH recipes, Run through the
// prompt, Copy only for the other computer), the Tailscale recipe with its command Run, a restart,
// and Remove.
const { webkit, chromium, devices } = require('playwright');
const { spawn } = require('child_process');
const path = require('path');
const fs = require('fs');
const net = require('net');

const BIN = process.env.PRISM_BIN;
const ROOT = process.env.WEB_ROOT;
const SHOTS = process.env.REMOTE_SHOTS;
const PREFS = path.join(process.env.PRISM_STATE_DIR, 'prefs');
const TS_LOG = process.env.FAKE_TS_LOG;
const PROMPT_LOG = process.env.FAKE_PROMPT_LOG;

function freePort() {
  return new Promise((resolve) => {
    const s = net.createServer();
    s.listen(0, '127.0.0.1', () => { const p = s.address().port; s.close(() => resolve(p)); });
  });
}

let server = null;
function start() {
  return new Promise((resolve, reject) => {
    const p = spawn(BIN, ['web', 'start', '--root', ROOT], { stdio: ['ignore', 'pipe', 'inherit'] });
    let out = '';
    const timer = setTimeout(() => reject(new Error('prism web start did not start: ' + out)), 15000);
    p.stdout.on('data', (d) => {
      out += d;
      const m = out.match(/pairing code: (\d{3}-\d{3})/);
      if (m) { clearTimeout(timer); server = p; resolve(m[1]); }
    });
    p.on('exit', (c) => { clearTimeout(timer); if (!server) reject(new Error('prism web start exited ' + c + ': ' + out)); });
  });
}

let n = 0;
async function shot(page, name, el) {
  n += 1;
  const file = path.join(SHOTS, `${String(n).padStart(2, '0')}-${name}.png`);
  // The part in view at phone size (an element shot inside the scrolling area draws badly).
  if (el) await el.evaluate((e) => e.scrollIntoView({ block: 'start' }));
  await page.screenshot({ path: file, fullPage: false });
  console.log('shot', file);
}
function check(cond, what) {
  if (!cond) throw new Error('failed: ' + what);
  console.log('ok', what);
}

(async () => {
  fs.mkdirSync(PREFS, { recursive: true });
  const port = await freePort();
  // A file from before remote control went to ssh: its old keys are left alone.
  fs.writeFileSync(path.join(PREFS, 'prism.toml'),
    `[remote]\nweb = true\nweb_recipe = "ip"\nweb_address = "127.0.0.1"\nweb_port = ${port}\ncontrol = true\ncontrol_port = 7443\n`);
  const kind = process.env.WEB_BROWSER === 'webkit' ? webkit : chromium;
  const browser = await kind.launch();
  let code = await start();
  const url = `http://127.0.0.1:${port}/`;
  try {
    const ctx = await browser.newContext({ ...devices['iPhone 13'], colorScheme: 'light' });
    const page = await ctx.newPage();
    page.on('pageerror', (e) => { console.error('page error', e); process.exitCode = 1; });
    await page.goto(url);

    // Not paired: the pair page, nothing of the app.
    const box = page.getByRole('textbox', { name: 'Pairing code' });
    await box.waitFor();
    check(await page.getByRole('heading', { name: 'Pair this browser' }).isVisible(), 'a browser without a token sees the pair page');
    check(await page.locator('#nav-open').count() === 0, 'and not the app');
    await shot(page, 'pair-page');
    const wrong = code === '000-000' ? '111111' : '000000';
    await box.fill(wrong);
    check(await box.inputValue() === wrong.slice(0, 3) + '-' + wrong.slice(3), 'typed digits show as XXX-XXX');
    await page.getByRole('button', { name: 'Pair this browser' }).click();
    await page.getByRole('alert').filter({ hasText: '4 tries left' }).waitFor();
    await shot(page, 'pair-wrong-code');
    await box.fill(code.replace('-', ''));
    await page.getByRole('button', { name: 'Pair this browser' }).click();
    // Paired: the app itself.
    await page.locator('#nav-open').waitFor({ timeout: 10000 });
    const cookies = await ctx.cookies();
    const c = cookies.find((k) => k.name === `prism_pair_${port}`);
    check(c && c.httpOnly && c.sameSite === 'Strict', `the token is an HttpOnly SameSite=Strict cookie (${JSON.stringify(c && { httpOnly: c.httpOnly, sameSite: c.sameSite })})`);
    await page.getByRole('button', { name: /^Open project demo/ }).waitFor();
    await shot(page, 'paired-dashboard');

    // Settings > Remote access.
    await page.locator('#nav-open').click();
    await page.locator('#nav .app-navtop', { hasText: 'Settings' }).click();
    const sec = page.locator('details.app-sec[data-sec=remote]');
    await sec.waitFor();
    const web = page.getByRole('switch', { name: 'Web app' });
    check(await web.isChecked(), 'the Web app switch is on');
    check(await page.getByRole('button', { name: 'By IP' }).getAttribute('aria-pressed') === 'true', 'By IP is the recipe');
    await sec.locator('.app-addr-text', { hasText: url }).waitFor();
    check(await sec.locator('[data-share-note]').innerText().then((t) => /not on an iPhone/.test(t) && /Android/.test(t)), 'Remote access says sharing to Prism does not work on iPhone');
    check(await sec.locator('[data-remote-status=web]').innerText().then((t) => t.includes('Running, serving this page')), 'the status line says it runs here');
    check(await sec.locator('[data-browser="iPhone · Safari"]').isVisible(), 'this phone is listed as a paired browser');
    const sizes = await sec.locator('.app-sec-body button.ui-btn').evaluateAll((bs) => bs.filter((b) => b.offsetParent).map((b) => b.getBoundingClientRect().height));
    check(sizes.every((s) => s >= 43), `44 px touch targets (${sizes.join(',')})`);
    const wide = await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1);
    check(wide, 'nothing runs off the side of the phone');
    await shot(page, 'remote-access');
    check((await page.locator('#crumbs').innerText()).includes('Settings'), 'the top bar says Settings');
    await shot(page, 'remote-access-lower', sec.locator('.app-addr').first());

    // A new pairing code.
    await page.getByRole('button', { name: /^(New code|Show a code)$/ }).click();
    await sec.locator('.app-paircode').first().waitFor();
    const shown = await sec.locator('.app-paircode').first().innerText();
    check(/^\d{3}-\d{3}$/.test(shown), `a new code shows as XXX-XXX (${shown})`);
    await shot(page, 'remote-new-code', sec.locator('[data-remote-status=web]'));

    // Control this computer from another one: no switch and no server, ssh recipes instead.
    check(await page.getByRole('switch', { name: 'Remote control' }).count() === 0, 'there is no Remote control switch');
    check(await sec.locator('[data-remote-status=control]').count() === 0, 'and no remote control server');
    const head = sec.locator('#control-head');
    await head.waitFor();
    check((await head.innerText()) === 'Control this computer from another one', 'the section says Control this computer from another one');
    const ways = sec.getByRole('group', { name: 'How the other computer reaches this one' });
    check(await ways.getByRole('button', { name: 'Over Tailscale SSH' }).getAttribute('aria-pressed') === 'true', 'Over Tailscale SSH is shown first when Tailscale runs');
    const ctl = sec.locator('.app-control[data-way=tailscale]');
    await sec.locator('.app-addr-text', { hasText: /@devai\.tail1\.ts\.net$/ }).waitFor();
    const tsCmd = ctl.locator('[data-cmd=tailscale-ssh]');
    check((await tsCmd.locator('.app-cmd-text').innerText()) === 'tailscale set --ssh', 'this computer: tailscale set --ssh');
    const addCmd = ctl.locator('[data-cmd=there-add]');
    const addText = await addCmd.locator('.app-cmd-text').innerText();
    check(/^prism remote add \S+@devai\.tail1\.ts\.net:~\/your-project$/.test(addText), `the other computer: ${addText}`);
    check(await addCmd.getByRole('button', { name: /^Run:/ }).count() === 0 && await addCmd.getByRole('button', { name: /^Copy:/ }).count() === 1, "the other computer's commands are Copy only");
    check((await ctl.locator('.app-cmd-text').allInnerTexts()).every((t) => !t.includes('sudo')), 'no command says sudo');
    await shot(page, 'control-tailscale', head);
    await tsCmd.getByRole('button', { name: /^Run:/ }).click();
    const sheet0 = page.locator('dialog#confirm');
    await sheet0.waitFor();
    check((await sheet0.innerText()).includes('tailscale set --ssh'), 'tailscale set --ssh is shown before it runs');
    await sheet0.getByRole('button', { name: 'Run' }).click();
    await tsCmd.locator('.app-check', { hasText: 'Done' }).waitFor({ timeout: 15000 });
    check(fs.readFileSync(PROMPT_LOG, 'utf8').includes('sh -c tailscale set --ssh'), 'it went through the (fake) password prompt, never sudo');
    await shot(page, 'control-tailscale-ran', tsCmd);
    await ways.getByRole('button', { name: 'Over ssh' }).click();
    const ssh = sec.locator('.app-control[data-way=ssh]');
    await ssh.waitFor();
    const sshTarget = await sec.locator('.app-addr-text', { hasText: /^\S+@/ }).innerText();
    check(/^\S+@(\d+\.\d+\.\d+\.\d+|\S+)$/.test(sshTarget), `ssh: the other computer logs in as ${sshTarget}`);
    const sshCmds = await ssh.locator('.app-cmd-text').allInnerTexts();
    check(sshCmds.some((t) => t.startsWith('systemctl enable --now ssh')), `this computer: turn on the ssh server (${sshCmds.join(' | ')})`);
    check(sshCmds.includes(`prism remote check ${sshTarget}`) && sshCmds.includes(`ssh-copy-id ${sshTarget}`), 'the other computer: ssh-copy-id and prism remote check with the address filled in');
    check(sshCmds.every((t) => !t.includes('sudo')), 'no ssh command says sudo');
    const sizes2 = await sec.locator('.app-control button.ui-btn').evaluateAll((bs) => bs.filter((b) => b.offsetParent).map((b) => b.getBoundingClientRect().height));
    check(sizes2.every((s) => s >= 43), `44 px touch targets in the control recipes (${sizes2.join(',')})`);
    check(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1), 'the recipes fit the phone');
    await shot(page, 'control-ssh', head);
    await ways.getByRole('button', { name: 'Over Tailscale SSH' }).click();

    // The Tailscale recipe: a restart is asked for, and its one command runs through the prompt.
    await page.getByRole('button', { name: 'Over Tailscale', exact: true }).click();
    await sec.getByText('Restart to use them').waitFor();
    await sec.locator('.app-addr-text', { hasText: `https://devai.tail1.ts.net:${port}/` }).waitFor();
    const cmd = sec.locator('[data-cmd=tailscale-operator]');
    await cmd.waitFor();
    check((await cmd.locator('.app-cmd-text').innerText()).startsWith('tailscale set --operator='), 'the Tailscale recipe shows tailscale set --operator');
    await shot(page, 'remote-tailscale-command', sec.locator('.app-addr').first());
    await cmd.getByRole('button', { name: /^Run:/ }).click();
    const sheet = page.locator('dialog#confirm');
    await sheet.waitFor();
    check((await sheet.innerText()).includes('tailscale set --operator='), 'the command is shown before it runs');
    await shot(page, 'remote-run-confirm');
    await sheet.getByRole('button', { name: 'Run' }).click();
    await cmd.locator('.app-check', { hasText: 'Done' }).waitFor({ timeout: 15000 });
    check((await cmd.locator('.app-cmd-out').innerText()).includes('fake prompt ran'), 'its result is shown after');
    check(fs.readFileSync(PROMPT_LOG, 'utf8').includes('sh -c tailscale set --operator='), 'it went through the (fake) password prompt');
    await shot(page, 'remote-run-result', cmd);

    // Restart: the web app comes back over Tailscale (published with tailscale serve), no code.
    await sec.locator('[data-remote-status=web]').scrollIntoViewIfNeeded();
    await sec.getByRole('button', { name: 'Restart' }).first().click();
    await page.locator('dialog#confirm').getByRole('button', { name: 'Restart' }).click();
    await page.waitForTimeout(500);
    await page.reload();
    await page.locator('#nav-open').waitFor({ timeout: 15000 });
    await page.locator('#nav-open').click();
    await page.locator('#nav .app-navtop', { hasText: 'Settings' }).click();
    await sec.locator('[data-remote-status=web]', { hasText: 'Running' }).waitFor({ timeout: 15000 });
    check(!(await sec.getByText('Restart to use them').count()), 'no restart asked for any more');
    check(fs.readFileSync(TS_LOG, 'utf8').includes(`serve --bg --https=${port} http://127.0.0.1:${port}`), 'tailscale serve publishes it');
    check(await sec.locator('.app-paircode').count() === 0, 'no pairing over Tailscale');
    await shot(page, 'remote-over-tailscale', sec.locator('.app-segment').first());

    // Back to By IP, then Remove this phone: the next visit gets the pair page again.
    await page.getByRole('button', { name: 'By IP' }).click();
    await sec.getByText('Restart to use them').waitFor();
    await sec.getByRole('button', { name: 'Restart' }).first().click();
    await page.locator('dialog#confirm').getByRole('button', { name: 'Restart' }).click();
    await page.waitForTimeout(500);
    check(fs.readFileSync(TS_LOG, 'utf8').includes(`serve --https=${port} off`), 'leaving Tailscale takes it off the tailnet');
    const pairedSocket = page.waitForEvent('websocket');
    await page.reload();
    await page.locator('#nav-open').waitFor({ timeout: 15000 });
    await page.locator('#nav-open').click();
    await page.locator('#nav .app-navtop', { hasText: 'Settings' }).click();
    const me = sec.locator('[data-browser="iPhone · Safari"]');
    await me.waitFor();
    await shot(page, 'remote-paired-browsers', sec.locator('.app-sub', { hasText: 'Pairing' }));
    // Observe closure outside the page. Its own reload destroys the JS context.
    const socket = await pairedSocket;
    await me.getByRole('button', { name: /^Remove/ }).click();
    await Promise.all([
      socket.waitForEvent('close', { timeout: 5000 }),
      page.locator('dialog#confirm').getByRole('button', { name: 'Remove' }).click(),
    ]);
    check(true, 'removing this browser closes its open connection');
    await page.getByRole('heading', { name: 'Pair this browser' }).waitFor();
    check(true, 'a removed browser is asked to pair again');
    await shot(page, 'pair-again');

    // Stop from another process (as another window would): the mark keeps it down.
    server.kill('SIGTERM');
  } finally {
    if (server) server.kill('SIGKILL');
    await browser.close();
  }
})().catch((e) => { console.error(e); process.exit(1); });
