// A phone connected to a server with no harness. Add the fake program only after
// the refusal, so Check setup has to refresh a real, already-open conversation.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { spawn, execFileSync } = require('node:child_process');
const { chromium, webkit, devices } = require('playwright');
const { enter } = require('./enter.cjs');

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

// Count every message bubble drawn from now on, even one removed again at once.
async function watchBubbles(page) {
  await page.evaluate(() => {
    window.__bubbles = 0;
    new MutationObserver((list) => {
      for (const m of list) for (const n of m.addedNodes) if (n.nodeType === 1 && n.matches('.app-msg.user')) window.__bubbles += 1;
    }).observe(document.querySelector('#transcript') || document.body, { childList: true, subtree: true });
  });
}
// Note every notice shown from now on, even one gone again.
async function watchToasts(page) {
  await page.evaluate(() => {
    window.__toasts = [];
    new MutationObserver(() => { const t = document.querySelector('#toasts').innerText.trim(); if (t) window.__toasts.push(t); })
      .observe(document.querySelector('#toasts'), { childList: true, subtree: true, characterData: true });
  });
}
const harnessNames = ['Claude Code', 'pi', 'Codex', 'OpenCode'];
// No notice since watchToasts names a harness other than the chat's own (`name`).
async function onlyHarness(page, name) {
  const said = await page.evaluate(() => window.__toasts);
  const other = said.filter(t => harnessNames.some(h => h !== name && new RegExp(`\\b${h}\\b`).test(t)));
  assert.deepEqual(other, [], `a notice names another harness than ${name}`);
}
// The setup card needs the person: tinted, a red stripe, a badge naming the reason; the header
// says the same (never "Not started" or "Ready").
async function needsYou(page) {
  const card = page.locator('.app-install');
  assert.equal(await card.getAttribute('data-status'), 'needsYou');
  assert.equal((await card.locator('.app-badge').innerText()).trim(), 'Install needed');
  const look = await card.evaluate(el => ({ bg: getComputedStyle(el).backgroundColor, stripe: getComputedStyle(el, '::before').width }));
  assert.notEqual(look.bg, 'rgb(255, 255, 255)');
  assert.equal(look.stripe, '3px');
  const header = page.locator('#chat-status .ui-status');
  assert.equal((await header.innerText()).trim(), 'Install needed');
  assert.equal(await header.getAttribute('data-status'), 'needsYou');
  assert.equal(await page.evaluate(() => window.__bubbles), 0, 'no message bubble flashed before the card');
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
    await watchBubbles(page);
    await enter(box);
    await chat.getByText('Claude Code is not installed on this computer.').waitFor();
    await checkLinks(chat);
    assert.equal(await box.inputValue(), 'please keep my draft');
    assert.equal(await chat.locator('.app-msg.user, .app-note.error').count(), 0);
    await needsYou(page);
    assert.equal(await chat.getByRole('button', { name: 'Check setup' }).count(), 1);
    assert.ok(await chat.evaluate(el => el.scrollWidth <= el.clientWidth));
    await page.screenshot({ path: path.join(process.env.WEB_SHOTS, 'clean-chat.png') });

    await chat.getByRole('button', { name: 'Check setup' }).click();
    const setup = page.locator('[data-sec="checkup"][open]');
    const install = setup.getByRole('link', { name: 'How to install' });
    await install.waitFor();
    assert.equal(await install.getAttribute('href'), urls['Claude Code']);
    // The link is as wide as its words, not the row: blank space beside it must not open the download page.
    const [linkW, rowW] = await install.evaluate(a => [a.getBoundingClientRect().width, a.closest('.app-check').getBoundingClientRect().width]);
    assert.ok(linkW < rowW * 0.5, `the install link is ${linkW}px in a ${rowW}px row`);
    await setup.scrollIntoViewIfNeeded();
    await page.screenshot({ path: path.join(process.env.WEB_SHOTS, 'clean-setup-link.png') });
    const again = await setup.getByRole('button', { name: 'Check again' }).evaluate(b => [b.getBoundingClientRect().width, b.parentElement.getBoundingClientRect().width]);
    assert.ok(again[0] < again[1] * 0.9 || again[1] < 200, `Check again is ${again[0]}px in a ${again[1]}px section`);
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
    await enter(box);
    await chat.getByText('Prism could not start Claude Code.').waitFor();
    await checkLinks(chat);
    assert.equal(await box.inputValue(), 'please keep my draft');
    await chat.getByRole('button', { name: 'Check setup' }).click();
    await install.waitFor();
    fs.copyFileSync(process.env.PRISM_CLAUDE_BIN, env.PRISM_CLAUDE_BIN);
    fs.chmodSync(env.PRISM_CLAUDE_BIN, 0o755);
    // Opening Settings reads the setup again; when that read comes after the copy, the setup is
    // already fine and Check again (shown only for a problem) is gone before it can be clicked.
    const installed = setup.getByText('Claude Code is installed.');
    // A read that started before the install must not answer for the Check again after it.
    await watchToasts(page);
    await setup.getByRole('button', { name: 'Check again' }).click({ timeout: 5000 })
      .catch(async (e) => { if (!(await installed.isVisible())) throw e; });
    await installed.waitFor();
    await page.waitForTimeout(500);
    assert.deepEqual((await page.evaluate(() => window.__toasts)).filter(t => /Claude Code/.test(t)), [], 'no notice says Claude Code is missing once it is installed');
    await page.locator('.ui-bottombar').getByRole('button', { name: 'Chat' }).click();
    assert.equal(await box.inputValue(), 'please keep my draft');
    assert.equal(await chat.getByRole('link', { name: 'Get pi' }).count(), 0);
    assert.equal(await chat.locator('.app-msg.user').count(), 0);
    await enter(box);
    await chat.getByText('echo please keep my draft', { exact: true }).waitFor();
    assert.equal(await chat.getByText('please keep my draft', { exact: true }).count(), 1);

    // A chat set to OpenCode, which this server does not have: the card names OpenCode, no
    // bubble flashes first, and Check setup checks OpenCode (not Claude Code, the project's).
    // (The picker lists installed harnesses only: the chat was set to OpenCode before it went.)
    await page.evaluate(() => { chat.pick = { model: 'opencode:opencode/free', effort: null }; localStorage.setItem(pickKey(), JSON.stringify(chat.pick)); chip(); });
    await box.fill('which harness');
    await watchBubbles(page);
    await watchToasts(page);
    await enter(box);
    await chat.getByText('OpenCode is not installed on this computer.').waitFor();
    assert.equal(await box.inputValue(), 'which harness');
    await needsYou(page);
    await page.screenshot({ path: path.join(process.env.WEB_SHOTS, 'clean-opencode-card.png') });
    await chat.getByRole('button', { name: 'Check setup' }).click();
    await setup.getByText('OpenCode is not installed on this computer.').waitFor();
    assert.doesNotMatch(await setup.innerText(), /Claude Code is installed|signed in to Claude/);
    await setup.getByRole('button', { name: 'Check again' }).click();
    await page.locator('#toasts').getByText(/OpenCode is not installed/).waitFor();
    await onlyHarness(page, 'OpenCode');
    // Back in the chat the card says it: the notice from Settings does not follow.
    await page.locator('.ui-bottombar').getByRole('button', { name: 'Chat' }).click();
    assert.equal(await page.locator('#toasts .ui-toast').count(), 0, 'the Check setup notice stays in Settings');
    await chat.getByText('OpenCode is not installed on this computer.').waitFor();
    await page.screenshot({ path: path.join(process.env.WEB_SHOTS, 'clean-opencode-checkup.png') });
    assert.deepEqual(errors, []);
  } finally {
    server.kill();
    await browser.close();
  }
})().catch(e => { console.error(e); process.exitCode = 1; });
