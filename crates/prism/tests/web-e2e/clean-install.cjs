// A phone connected to a server with no harness. Add the fake program only after
// the refusal, so Check setup has to refresh a real, already-open conversation.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { spawn, execFileSync } = require('node:child_process');
const { chromium, webkit, devices } = require('playwright');

const bin = process.env.PRISM_BIN;
const root = path.join(path.dirname(process.env.WEB_ROOT), 'clean');
const project = path.join(root, 'new-project');
const state = path.join(path.dirname(root), 'clean-state');
const env = { ...process.env, HOME: process.env.WEB_HOME, PRISM_STATE_DIR: state, PRISM_TEST_DIR: path.join(state, 't') };
for (const name of ['CLAUDE', 'PI', 'CODEX', 'OPENCODE', 'AGY']) env['PRISM_' + name + '_BIN'] = path.join(state, name);
const urls = {
  'Claude Code': 'https://claude.com/claude-code',
  pi: 'https://pi.dev/',
  Codex: 'https://developers.openai.com/codex/cli/',
  OpenCode: 'https://opencode.ai/download',
};
function start(server) {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('Prism did not start')), 15000);
    server.on('error', reject);
    server.on('exit', code => { clearTimeout(timer); reject(new Error('Prism exited ' + code)); });
    let out = '';
    server.stdout.on('data', chunk => {
      out += chunk;
      const match = out.match(/open (http:\/\/127\.0\.0\.1:\d+\/)/);
      if (match) { clearTimeout(timer); resolve(match[1]); }
    });
  });
}
async function checkLinks(scope) {
  for (const [name, url] of Object.entries(urls)) {
    const a = scope.getByRole('link', { name: 'Get ' + name, exact: true });
    await a.waitFor();
    assert.equal(await a.getAttribute('href'), url);
    assert.equal(await a.getAttribute('target'), '_blank');
    assert.match(await a.getAttribute('rel'), /noopener/);
  }
}

(async () => {
  fs.mkdirSync(root);
  fs.mkdirSync(env.PRISM_TEST_DIR, { recursive: true });
  const browser = await (process.env.WEB_BROWSER === 'webkit' ? webkit : chromium).launch();
  const server = spawn(bin, ['web', '--listen', '127.0.0.1:0', '--root', root], { env, stdio: ['ignore', 'pipe', 'inherit'] });
  try {
    const url = await start(server);
    const page = await browser.newPage({ ...devices['iPhone 13'], viewport: { width: 390, height: 844 } });
    const errors = [];
    page.on('pageerror', e => errors.push(e.message));
    await page.goto(url);
    await page.getByText('No projects here yet').waitFor();
    await page.getByText(/server.*folder and its subfolders/i).waitFor();
    await page.getByText('Where Prism looks').click();
    await page.getByText(root, { exact: true }).waitFor();

    fs.mkdirSync(project);
    execFileSync(bin, ['init'], { cwd: project, env });
    await page.reload();
    await page.getByRole('button', { name: /^Open project new-project/ }).click();
    const chat = page.getByRole('log', { name: 'Conversation' });
    await chat.getByText('Install a harness to chat and run tasks.').waitFor();
    await checkLinks(chat);
    const box = page.getByRole('textbox', { name: 'Message' });
    await box.fill('please keep my draft');
    await box.press('Enter');
    await chat.getByText('Claude Code is not installed on this computer.').waitFor();
    await checkLinks(chat);
    assert.equal(await box.inputValue(), 'please keep my draft');
    assert.equal(await chat.locator('.app-msg.user, .app-note.error').count(), 0);
    assert.equal(await chat.getByRole('button', { name: 'Check setup' }).count(), 1);
    assert.ok(await chat.evaluate(el => el.scrollWidth <= el.clientWidth));
    await page.screenshot({ path: path.join(process.env.WEB_SHOTS, 'clean-chat.png') });

    await chat.getByRole('button', { name: 'Check setup' }).click();
    const setup = page.locator('[data-sec="checkup"][open]');
    const install = setup.getByRole('link', { name: 'How to install' });
    await install.waitFor();
    assert.equal(await install.getAttribute('href'), urls['Claude Code']);
    assert.doesNotMatch(await setup.innerText(), /not signed in/);
    const models = page.locator('[data-sec="models"]');
    if (!(await models.evaluate(el => el.open))) await models.locator('summary').first().click();
    await checkLinks(models);
    assert.ok(await models.evaluate(el => el.scrollWidth <= el.clientWidth));
    assert.doesNotMatch(await page.locator('#view-settings').innerText(), /No harness installed|No models available/);
    assert.equal(await page.locator('[data-sec="sizes"]').count(), 0);
    await models.scrollIntoViewIfNeeded();
    await page.screenshot({ path: path.join(process.env.WEB_SHOTS, 'clean-models.png') });

    await setup.getByRole('button', { name: 'Check again' }).click();
    await page.locator('#toasts').getByText('Claude Code is not installed on this computer.').waitFor();
    await page.locator('#toasts').getByText(/restart Prism and check again/).waitFor();
    fs.writeFileSync(env.PRISM_CLAUDE_BIN, '#!/bin/sh\nexit 1\n', { mode: 0o755 });
    await setup.getByRole('button', { name: 'Check again' }).click();
    await setup.getByText('Prism could not start Claude Code.').waitFor();
    await page.locator('.ui-bottombar').getByRole('button', { name: 'Chat' }).click();
    await box.press('Enter');
    await chat.getByText('Prism could not start Claude Code.').waitFor();
    await checkLinks(chat);
    assert.equal(await box.inputValue(), 'please keep my draft');
    await chat.getByRole('button', { name: 'Check setup' }).click();
    await install.waitFor();
    fs.copyFileSync(process.env.PRISM_CLAUDE_BIN, env.PRISM_CLAUDE_BIN);
    fs.chmodSync(env.PRISM_CLAUDE_BIN, 0o755);
    await setup.getByRole('button', { name: 'Check again' }).click();
    await setup.getByText('Claude Code is installed.').waitFor();
    await page.locator('.ui-bottombar').getByRole('button', { name: 'Chat' }).click();
    assert.equal(await box.inputValue(), 'please keep my draft');
    assert.equal(await chat.getByRole('link', { name: 'Get pi' }).count(), 0);
    assert.equal(await chat.locator('.app-msg.user').count(), 0);
    await box.press('Enter');
    await chat.getByText('echo please keep my draft', { exact: true }).waitFor();
    assert.equal(await chat.getByText('please keep my draft', { exact: true }).count(), 1);
    assert.deepEqual(errors, []);
  } finally {
    server.kill();
    await browser.close();
  }
})().catch(e => { console.error(e); process.exitCode = 1; });
