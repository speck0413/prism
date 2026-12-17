// Settings > Models > Model servers (see run.sh): add a server through the form with a fake
// server that speaks /v1/models and /v1/messages, see the test result, the model list and the
// prefilled context size; the settings file keeps its comments, the key lands in a private file
// and never in the settings; the model shows in the picker with its real id and can join the
// fallback order; edit keeps the key; remove takes everything it added away; a server that fails
// the test is refused until "Save anyway".
const { chromium, devices } = require('playwright');
const { spawn } = require('child_process');
const http = require('http');
const path = require('path');
const fs = require('fs');

const BIN = process.env.PRISM_BIN;
const ROOT = process.env.MS_ROOT;
const SHOTS = process.env.MS_SHOTS;
const PREFS = path.join(process.env.PRISM_STATE_DIR, 'prefs');
const USER = path.join(PREFS, 'prism.toml');
let server = null;
let n = 0;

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
// A model server of the fake kind: lists one model with its context size, answers /v1/messages,
// and notes the credentials each call carried.
function fakeModelServer() {
  const seen = [];
  const s = http.createServer((req, res) => {
    seen.push({ url: req.url, auth: req.headers.authorization || '' });
    const json = (o) => { res.setHeader('content-type', 'application/json'); res.end(JSON.stringify(o)); };
    if (req.url === '/v1/models') return json({ object: 'list', data: [{ id: 'fake-model-7b', max_model_len: 65536 }] });
    if (req.url === '/v1/messages') {
      req.resume();
      // Save can spend 90 seconds checking the model. Cross the short RPC deadline.
      if (req.headers.authorization && seen.filter((c) => c.url === '/v1/messages' && c.auth).length === 1) {
        return req.on('end', () => setTimeout(() => json({ content: [{ type: 'text', text: 'hi' }] }), 16000));
      }
      return req.on('end', () => json({ id: 'm1', type: 'message', role: 'assistant', model: 'fake-model-7b', content: [{ type: 'text', text: 'hi' }], stop_reason: 'end_turn', usage: { input_tokens: 1, output_tokens: 1 } }));
    }
    res.statusCode = 404; res.end('{}');
  });
  return new Promise((r) => s.listen(0, '127.0.0.1', () => r({ s, port: s.address().port, seen })));
}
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
  fs.mkdirSync(PREFS, { recursive: true });
  fs.writeFileSync(USER, '# my own notes\n[fallback]\norder = ["claude"] # first Claude\n');
  const browser = await chromium.launch();
  const fake = await fakeModelServer();
  const port = await start();
  try {
    const ctx = await browser.newContext({ ...devices['iPhone 13'], viewport: { width: 390, height: 844 }, colorScheme: 'light' });
    const page = await ctx.newPage();
    page.on('pageerror', (e) => { console.error('page error', e); process.exitCode = 1; });
    await page.goto(`http://127.0.0.1:${port}/`);
    const menu = page.locator('#nav');
    const toSettings = async () => {
      await page.evaluate(() => document.activeElement && document.activeElement.blur());
      if (await menu.isHidden()) await page.locator('#nav-open').click();
      await menu.locator('.app-navtop', { hasText: 'Settings' }).click();
    };
    await page.getByRole('button', { name: /^Open project ms/ }).click();
    await toSettings();
    const sec = page.locator('details[data-sec=models]');
    await sec.locator('summary').click();
    const add = sec.locator('[data-ms-add]');
    await add.waitFor();
    check((await sec.innerText()).includes('Antigravity (agy) is not offered'), 'the section says plainly that agy cannot take a server');
    await add.click();
    const form = sec.locator('form[data-ms=form]');
    const harness = form.locator('[data-ms=harness]');
    check((await harness.locator('option').allInnerTexts()).map((t) => t.replace(/ \(not installed\)/, '')).join('|') === 'Claude Code|pi', 'exactly the harnesses that take a server are offered');
    await form.locator('[data-ms=name]').fill('open-cc');
    await form.locator('[data-ms=address]').fill(`http://127.0.0.1:${fake.port}/`);
    await form.locator('[data-ms-test]').click();
    const result = form.locator('[data-ms=result]');
    await result.waitFor();
    const words = await result.innerText();
    check(/answers/.test(words) && /fake-model-7b/.test(words) && /65536/.test(words), `the test says what it found (${words.replace(/\n/g, ' / ')})`);
    check(await form.locator('select[data-ms=model]').inputValue() === 'fake-model-7b', 'the model list comes from the server');
    check(await form.locator('[data-ms=context]').inputValue() === '65536', 'the context window is prefilled from the server');
    check(await form.locator('[data-ms=one]').isChecked(), 'one call at a time is on by default');
    await form.locator('[data-ms=key]').fill('sk-test-key-9876');
    // A background reload (the page's own loaders) must not drop typed text or the cursor.
    await form.locator('[data-ms=name]').click();
    await page.keyboard.type('x');
    await page.evaluate(() => Promise.all([loadSettings(), loadFallback(), loadModelServers(), loadRemote()]));
    check(await form.locator('[data-ms=name]').inputValue() === 'open-ccx' && await page.evaluate(() => document.activeElement && document.activeElement.dataset.ms) === 'name', 'a background reload keeps the typed text and the focus');
    await page.keyboard.press('Backspace');
    await form.scrollIntoViewIfNeeded();
    await shot(page, 'form-390');
    // Enter in a field saves (the form submits).
    await page.evaluate(() => { window.saveSocket = rpc.ws; });
    await form.locator('[data-ms=name]').press('Enter');
    await sec.locator('[data-ms-row=open-cc]').waitFor({ timeout: 30000 });
    check(await page.evaluate(() => rpc.ws === window.saveSocket && !ms.form), 'a slow save finishes on the original connection and closes the form');
    check((await sec.locator('[data-ms-row=open-cc]').innerText()).includes('fake-model-7b'), 'the saved server is listed with its model id');
    const text = fs.readFileSync(USER, 'utf8');
    check(text.includes('# my own notes') && text.includes('order = ["claude"] # first Claude'), 'the settings file kept its comments and tables');
    check(/\[models\.open-cc\]/.test(text) && text.includes('backend = "claude"') && text.includes('context_window = 65536') && text.includes('slots = 1') && text.includes(`base_url = "http://127.0.0.1:${fake.port}"`), 'the entry is in the user settings file');
    check(!text.includes('sk-test-key-9876'), 'the key is not in the settings file');
    const keyFile = path.join(PREFS, 'keys', 'open-cc.key');
    check(fs.readFileSync(keyFile, 'utf8').trim() === 'sk-test-key-9876' && (fs.statSync(keyFile).mode & 0o777) === 0o600, 'the key is in a private file');
    check(!(await page.content()).includes('sk-test-key-9876'), 'the key is not shown back on the page');
    check(fake.seen.some((c) => c.url === '/v1/messages' && c.auth === 'Bearer sk-test-key-9876'), 'the test sent the key to the server');
    check(!fs.existsSync(path.join(ROOT, 'ms', '.prism', 'prism.toml')) || !fs.readFileSync(path.join(ROOT, 'ms', '.prism', 'prism.toml'), 'utf8').includes('open-cc'), 'nothing was written to the project');
    // In the picker with its real model id, and in the fallback list's choices.
    await page.locator('.ui-bottombar').getByRole('button', { name: 'Chat' }).click();
    await page.evaluate(() => newChat());
    await page.locator('#model-chip').click();
    const msheet = page.getByRole('dialog', { name: 'Model and effort' });
    await msheet.waitFor();
    const own = msheet.getByRole('menuitemradio', { name: /open-cc/ });
    check(await own.count() === 1 && (await own.innerText()).includes('fake-model-7b'), 'the new model is in the picker with its real model id');
    await shot(page, 'picker-390');
    await msheet.getByRole('button', { name: 'Done' }).click();
    // A pi model whose server takes a real level (thinking_format "qwen-effort"): four levels,
    // and not the sentence for a server that only turns thinking on or off.
    const userText = fs.readFileSync(USER, 'utf8');
    fs.appendFileSync(USER, '\n[models.qweff]\nbackend = "pi"\nbase_url = "http://127.0.0.1:1/v1"\nmodel = "qweff-35b"\nthinking_format = "qwen-effort"\n[models.qwonoff]\nbackend = "pi"\nbase_url = "http://127.0.0.1:1/v1"\nmodel = "qwonoff-35b"\nthinking_format = "qwen-chat-template"\n');
    await page.reload();
    await page.evaluate(() => newChat());
    await page.locator('#model-chip').click();
    await msheet.waitFor();
    await msheet.getByLabel('Harness', { exact: true }).selectOption('pi');
    await msheet.getByRole('menuitemradio', { name: /qweff/ }).click();
    const effMenu = msheet.getByRole('menu', { name: 'Effort' });
    await effMenu.waitFor();
    const effWords = (await effMenu.getByRole('menuitemradio').allInnerTexts()).map((t) => t.replace(/✓/g, '').trim().split('\n')[0].trim()).filter(Boolean);
    check(JSON.stringify(effWords) === JSON.stringify(['Default', 'Off', 'Low', 'High', 'Extra high']), `a qwen-effort model offers Default, Off, Low, High, Extra high (${effWords})`);
    check(!/only turns thinking on or off/.test(await msheet.innerText()), 'no on/off sentence for a model that takes levels');
    await msheet.getByRole('menuitemradio', { name: /qwonoff/ }).click();
    await msheet.getByText('only turns thinking on or off').waitFor();
    check(true, 'a qwen-chat-template model still says it only turns thinking on or off');
    fs.writeFileSync(USER, userText);
    await msheet.getByRole('button', { name: 'Done' }).click();
    // The reload closed the section: open it again for the rest.
    await page.reload();
    await toSettings();
    await sec.locator('summary').click();
    await toSettings();
    await page.locator('details[data-sec=harnesses] summary').click();
    check(await page.locator('[data-fallback-add="open-cc"]').count() === 1, 'it can join the fallback order');
    // Harnesses I use: off by default, saved in the user's file, and only a ticked one is checked.
    const lines = async () => (await page.evaluate((p) => rpc.call('checkup', { path: p }), path.join(ROOT, 'ms'))).lines;
    const calls = () => fs.readFileSync(process.env.FAKE_CODEX_LOG, 'utf8').split('\n').filter((l) => l.startsWith('login status')).length;
    const tick = page.locator('[data-used-key=codex] input');
    check(await tick.count() === 1 && !(await tick.isChecked()), 'Codex is not in "Harnesses I use" by default');
    await lines();
    check(calls() === 0 && !(await lines()).some((l) => /Codex/.test(l.text)), 'a Claude-only setup runs no other check');
    await tick.check();
    for (let i = 0; i < 100 && !fs.readFileSync(USER, 'utf8').includes('[harnesses]'); i++) await new Promise((r) => setTimeout(r, 100));
    const saved = fs.readFileSync(USER, 'utf8');
    check(saved.includes('[harnesses]') && /used\s*=\s*\[\s*"codex"\s*\]/.test(saved), 'the choice is in the user settings file: ' + JSON.stringify(saved.slice(-120)));
    await page.evaluate(() => { fallback.data = null; return loadFallback(); });
    await page.locator('[data-used-key=codex] input').waitFor();
    check(await page.locator('[data-used-key=codex] input').isChecked(), 'the choice is read back from the host');
    check((await lines()).some((l) => l.level === 'ok' && /signed in to Codex/.test(l.text)), 'a signed-in Codex shows as signed in');
    fs.writeFileSync(process.env.FAKE_CODEX_STATE, 'out\n');
    const red = (await lines()).find((l) => /not signed in to Codex/.test(l.text));
    check(red && red.level === 'problem' && red.text.includes('codex login') && !JSON.stringify(red).includes('ChatGPT'), 'a signed-out Codex is red and names its own sign-in command');
    await page.locator('[data-used-key=codex] input').uncheck();
    for (let i = 0; i < 100 && fs.readFileSync(USER, 'utf8').includes('"codex"'); i++) await new Promise((r) => setTimeout(r, 100));
    const before = calls();
    await lines();
    check(calls() === before && !fs.readFileSync(USER, 'utf8').includes('"codex"'), 'unticking stops the check');
    // Edit: the key stays unless asked; remove takes everything away.
    await sec.locator('[data-ms-edit=open-cc]').click();
    check(await form.locator('[data-ms=name]').isDisabled(), 'a name is not changed by Edit');
    check(/key is saved/.test(await form.locator('[data-ms=key]').getAttribute('placeholder')), 'Edit says a key is saved, without showing it');
    await form.locator('[data-ms=context]').fill('32768');
    await form.locator('[data-ms-save]').click();
    await page.waitForFunction(() => document.body.innerText.includes('32768 tokens'), null, { timeout: 30000 });
    check(fs.existsSync(keyFile) && fs.readFileSync(USER, 'utf8').includes('context_window = 32768'), 'Edit changed the context window and kept the key');
    // A server that does not answer is refused until "Save anyway".
    await sec.locator('[data-ms-add]').click();
    await form.locator('[data-ms=name]').fill('gone');
    await form.locator('[data-ms=address]').fill('http://127.0.0.1:9');
    await form.locator('[data-ms=model]').fill('some-model');
    await form.locator('[data-ms=context]').fill('8192');
    await form.locator('[data-ms-save]').click();
    await form.locator('[data-ms-force]').waitFor({ timeout: 30000 });
    check(/Nothing answers/.test(await form.locator('[data-ms=result]').innerText()) && !fs.readFileSync(USER, 'utf8').includes('[models.gone]'), 'a server that does not answer is not saved');
    // pi: the address is kept the way pi wants it.
    await harness.selectOption('pi');
    await form.locator('[data-ms=address]').fill(`http://127.0.0.1:${fake.port}`);
    await form.locator('[data-ms=name]').fill('open-pi');
    await form.locator('[data-ms-save]').click();
    await sec.locator('[data-ms-row=open-pi]').waitFor({ timeout: 30000 });
    check(fs.readFileSync(USER, 'utf8').includes(`base_url = "http://127.0.0.1:${fake.port}/v1"`), 'pi gets an address ending in /v1');
    // Wide screen.
    await page.setViewportSize({ width: 1280, height: 900 });
    await sec.locator('[data-ms-edit=open-cc]').click();
    await form.locator('[data-ms-test]').click();
    await form.locator('[data-ms=result]').waitFor();
    await page.waitForFunction(() => /answers on \/v1\/messages/.test(document.body.innerText), null, { timeout: 30000 });
    await shot(page, 'form-1280');
    await form.getByRole('button', { name: 'Cancel' }).click();
    for (const name of ['open-pi', 'open-cc']) {
      await sec.locator(`[data-ms-remove=${name}]`).click();
      await page.getByRole('button', { name: 'Remove', exact: true }).last().click();
      await sec.locator(`[data-ms-row=${name}]`).waitFor({ state: 'detached', timeout: 30000 });
    }
    const after = fs.readFileSync(USER, 'utf8');
    check(!after.includes('open-') && after.includes('# my own notes') && after.includes('order = ["claude"] # first Claude'), 'removing took away only what was added');
    check(!fs.existsSync(keyFile), 'the key file is gone with the server');
    console.log('model server e2e passed');
  } finally {
    await browser.close();
    if (server) server.kill();
    fake.s.close();
  }
})().catch((e) => { console.error(e); process.exit(1); });
