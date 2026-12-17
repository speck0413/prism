// Add a project on an iPhone (WebKit): a home folder with more folders than fit on the screen and
// a folder of git projects (so "Projects found" has plenty to show). The folder list must keep
// its room and scroll; the breadcrumbs, the ".." row and the filter move around; one folder is
// added. `node folders.cjs tree DIR` only makes the folder tree (the demo uses it too).
const fs = require('fs');
const path = require('path');
const { spawn, execFileSync } = require('child_process');

const DOCS = ['art', 'bank', 'books', 'budget', 'cars', 'class-notes', 'contracts', 'cooking', 'design', 'drafts',
  'ebooks', 'family', 'fitness', 'garden', 'gifts', 'health', 'house', 'insurance', 'journal', 'letters', 'manuals',
  'maps', 'medical', 'music-sheets', 'office', 'old-photos', 'podcasts', 'projects', 'receipts', 'recipes', 'resumes',
  'school', 'scans', 'taxes', 'travel', 'warranty', 'work'];
const REPOS = ['blog', 'budget-app', 'cli-tools', 'dotfiles', 'game-jam', 'garden-planner', 'home-lab', 'invoice-bot',
  'notes-app', 'photo-sorter', 'recipe-site', 'shop', 'trip-planner', 'weather-station'];
function tree(home) {
  const mk = (...p) => fs.mkdirSync(path.join(home, ...p), { recursive: true });
  for (const d of ['Desktop', 'Downloads', 'Music', 'Pictures', 'Public', 'Templates', 'Videos', '.cache']) mk(d);
  for (const d of DOCS) mk('Documents', d);
  for (const r of REPOS) mk('Documents', 'projects', r, '.git');
  for (const r of ['blog', 'shop']) mk('Documents', 'projects', r, '.prism');
  for (const d of ['clients', 'haunted-house', 'holiday-cards', 'invoices', 'reports']) mk('Documents', 'work', d);
  for (const d of ['acme-website-redesign-2026', 'northwind']) mk('Documents', 'work', 'clients', d);
  for (const d of ['assets', 'copy']) mk('Documents', 'work', 'clients', 'acme-website-redesign-2026', d);
}
if (process.argv[2] === 'tree') { tree(process.argv[3]); process.exit(0); }

const { webkit, devices } = require('playwright');
const BIN = process.env.PRISM_BIN;
const HOME = process.env.FOLDERS_HOME;
const SHOTS = process.env.FOLDERS_SHOTS;
let server = null;

function start() {
  return new Promise((resolve, reject) => {
    const p = spawn(BIN, ['web', '--listen', '127.0.0.1:0', '--root', path.join(HOME, 'Documents', 'projects')],
      { stdio: ['ignore', 'pipe', 'inherit'], env: { ...process.env, HOME, XDG_DATA_HOME: path.join(HOME, '.local', 'share') } });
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

// The folders the setup and remove checks use: a git repo, an older .prism with no .gitignore
// (blog), a person's own .prism/.gitignore (shop), a folder Prism cannot write in, and three to
// remove (kept, to the trash, deleted). They sit on the Desktop, out of the browsing checks' way.
const P = (...x) => path.join(HOME, 'Documents', ...x);
const D = (...x) => path.join(HOME, 'Desktop', ...x);
function more() {
  fs.mkdirSync(D('gitproj'), { recursive: true });
  execFileSync('git', ['init', '-q'], { cwd: D('gitproj') });
  fs.writeFileSync(P('projects', 'shop', '.prism', '.gitignore'), 'mine/\n');
  fs.mkdirSync(D('locked'), { recursive: true });
  fs.chmodSync(D('locked'), 0o555);
  for (const d of ['keepme', 'binme', 'dropme']) fs.mkdirSync(D(d), { recursive: true });
  fs.writeFileSync(D('dropme', 'notes.txt'), 'x');
  // An umbrella: not a repo itself, two repos inside.
  for (const r of ['poc', 'lib']) {
    fs.mkdirSync(D('umbrella', r), { recursive: true });
    execFileSync('git', ['init', '-q'], { cwd: D('umbrella', r) });
  }
}
const GITIGNORE = "# Prism's own folder stays out of git: chats, uploads, runs, memory and settings.\n*\n!.gitignore\n";

(async () => {
  tree(HOME);
  more();
  const browser = await webkit.launch();
  const port = await start();
  try {
    const ctx = await browser.newContext({ ...devices['iPhone 15'], deviceScaleFactor: 2, colorScheme: 'light' });
    const page = await ctx.newPage();
    page.on('pageerror', (e) => { console.error('page error', e); process.exitCode = 1; });
    const shot = async (name) => { if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); await page.screenshot({ path: `${SHOTS}/${name}.png` }); } };
    // A first load can be cut short when the page reloads itself once; load again then.
    await page.goto(`http://127.0.0.1:${port}/`).catch(() => page.goto(`http://127.0.0.1:${port}/`));
    await page.locator('#nav-open').tap();
    await page.locator('#nav .app-navtop', { hasText: 'Add a project' }).tap();
    const ap = page.locator('#add-project');
    await ap.getByRole('button', { name: 'Folder Documents' }).waitFor();
    // "Projects found" has filled in before the list is measured.
    await ap.locator('.app-likelysum', { hasText: '(12)' }).waitFor();
    await page.waitForTimeout(300);
    await shot('open');
    const list = ap.getByRole('list', { name: 'Folders' });
    // Sized from the window's edges (not dvh, which iOS 26 can make short in a Home Screen app).
    const geo = await ap.evaluate((d) => { const r = d.getBoundingClientRect(); return { bottom: r.bottom, h: r.height, vh: innerHeight }; });
    check(Math.abs(geo.bottom - geo.vh) <= 1 && Math.abs(geo.h - 0.85 * geo.vh) <= 2, `the sheet sits on the bottom edge at 85% of the window (${JSON.stringify(geo)})`);
    const room = async () => list.evaluate((el) => el.getBoundingClientRect().height);
    const r0 = await room();
    check(r0 >= 120, `the folder list has room for at least three folders on an iPhone (${Math.round(r0)} px)`);
    const crumbs = ap.getByRole('navigation', { name: 'Where you are' });
    const crumbNames = async () => (await crumbs.locator('.app-fcrumb').allInnerTexts()).map((s) => s.trim());
    check(JSON.stringify(await crumbNames()) === '["Home"]', `the breadcrumbs start at Home (${await crumbNames()})`);
    check(await ap.getByRole('button', { name: 'Up one folder' }).count() === 0, 'no ".." row at the top of Home');

    await ap.getByRole('button', { name: 'Folder Documents' }).tap();
    await ap.getByRole('button', { name: 'Folder work' }).waitFor({ state: 'attached' });
    // The list scrolls by itself; the crumbs, the filter button and the buttons stay in view.
    const inList = (name) => list.evaluate((el, name) => {
      const row = [...el.querySelectorAll('.app-folder')].find((b) => b.getAttribute('aria-label') === name);
      const a = el.getBoundingClientRect(); const b = row.getBoundingClientRect();
      return b.top >= a.top - 1 && b.bottom <= a.bottom + 1;
    }, name);
    check(!(await inList('Folder work')), 'work is below the bottom of the list at first');
    await list.evaluate((el) => { el.scrollTop = el.scrollHeight; });
    await page.waitForTimeout(200);
    check(await list.evaluate((el) => el.scrollTop) > 0 && await inList('Folder work'), 'the list scrolls down to work');
    const inView = async (loc) => loc.evaluate((el) => { const r = el.getBoundingClientRect(); return r.top >= 0 && r.bottom <= innerHeight && r.height > 0; });
    check(await inView(crumbs) && await inView(ap.getByRole('button', { name: 'Find a folder' })), 'the breadcrumbs and the search button stay at the top');
    check(await inView(ap.getByRole('button', { name: /^Add this folder/ })) && await inView(ap.getByRole('button', { name: 'Cancel' })), 'Cancel and Add this folder stay at the bottom');
    check(await ap.locator('.app-folder', { hasText: 'projects' }).count() === 1, 'projects is listed in Documents');
    await ap.getByRole('button', { name: 'Folder work' }).tap();
    await ap.getByRole('button', { name: 'Folder clients' }).tap();
    await ap.getByRole('button', { name: 'Folder acme-website-redesign-2026' }).tap();
    await ap.getByRole('button', { name: 'Folder assets' }).tap();
    await page.waitForFunction(() => document.querySelector('#add-project [aria-current="page"]')?.textContent.trim() === 'assets');
    check(JSON.stringify(await crumbNames()) === '["Home","Documents","work","clients","acme-website-redesign-2026","assets"]', `the breadcrumbs name every folder (${await crumbNames()})`);
    // A long path: the crumbs scroll sideways and show their end, the folder you are in.
    const end = await crumbs.evaluate((el) => {
      const cur = el.querySelector('[aria-current="page"]').getBoundingClientRect(); const r = el.getBoundingClientRect();
      return { wide: el.scrollWidth > el.clientWidth, shown: cur.right <= r.right + 1 && cur.left >= r.left - 1, oneLine: r.height < 48 };
    });
    check(end.wide && end.shown && end.oneLine, `a long path stays on one line and shows the folder you are in (${JSON.stringify(end)})`);
    await page.waitForTimeout(200);
    await shot('long-path');
    // Up two levels with the breadcrumbs, then one with "..".
    await crumbs.getByRole('button', { name: 'clients' }).tap();
    await page.waitForFunction(() => document.querySelector('#add-project [aria-current="page"]')?.textContent.trim() === 'clients');
    check(await ap.getByRole('button', { name: 'Folder northwind' }).count() === 1, 'a breadcrumb goes up two levels to clients');
    await shot('breadcrumbs');
    const up = ap.getByRole('button', { name: 'Up one folder' });
    check(await up.evaluate((el) => el.parentElement.firstElementChild === el && el.textContent.includes('..')), 'the ".." row is the first row of the list');
    await up.tap();
    await page.waitForFunction(() => document.querySelector('#add-project [aria-current="page"]')?.textContent.trim() === 'work');
    check(true, '".." goes up one folder to work');
    // The filter: narrows as you type, says so when nothing matches, Enter opens the one match.
    await ap.getByRole('button', { name: 'Find a folder' }).tap();
    const filter = ap.getByRole('textbox', { name: 'Filter folders' });
    await filter.waitFor();
    const shown = async () => (await list.locator('.app-folder:not(.app-up):visible .app-fname').allInnerTexts()).map((s) => s.trim());
    await filter.fill('H');
    check(JSON.stringify(await shown()) === '["haunted-house","holiday-cards"]', `"H" leaves the two folders with an h, any case (${await shown()})`);
    await filter.press('Enter');
    await page.waitForTimeout(300);
    check((await crumbNames()).at(-1) === 'work', 'Enter with two matches opens nothing');
    await filter.fill('zzz');
    check(await ap.getByText('No folders match').isVisible(), 'no match says "No folders match"');
    await filter.press('Escape');
    await page.waitForTimeout(300);
    check(await ap.isVisible() && await filter.count() === 0 && (await shown()).length === 5, 'Esc closes the filter, not the sheet, and shows every folder again');
    await ap.getByRole('button', { name: 'Find a folder' }).tap();
    await filter.fill('zzz');
    await ap.getByRole('button', { name: 'Clear the filter' }).tap();
    check(await filter.count() === 0 && (await shown()).length === 5, 'the clear button closes the filter');
    await ap.getByRole('button', { name: 'Find a folder' }).tap();
    await filter.fill('AUNT');
    check(JSON.stringify(await shown()) === '["haunted-house"]' && await up.isHidden(), 'part of a name leaves one folder (and no ".." while filtering)');
    await shot('filter');
    await filter.press('Enter');
    await page.waitForFunction(() => document.querySelector('#add-project [aria-current="page"]')?.textContent.trim() === 'haunted-house');
    check(true, 'Enter on the single match opens it');
    await ap.getByRole('button', { name: 'Add this folder: haunted-house' }).tap();
    await page.locator('#view-chat').waitFor({ state: 'visible' });
    await page.waitForTimeout(300);
    check(await page.locator('#setup-sheet').count() === 0, 'adding a folder asks nothing (no setup sheet)');
    check(fs.readFileSync(P('work', 'haunted-house', '.prism', '.gitignore'), 'utf8') === GITIGNORE
      && fs.existsSync(P('work', 'haunted-house', '.prism', 'prism.toml')), 'the folder is set up at once, its .prism/.gitignore keeping everything out of git');
    check(await page.locator('#setup-banner').count() === 0, 'a folder that is set up shows no banner');
    // Start a new project in the folder being browsed: name it, Create, land on Plan with New app.
    await page.locator('#nav-open').tap();
    await page.locator('#nav .app-navtop', { hasText: 'Add a project' }).tap();
    await ap.getByRole('button', { name: 'New project' }).tap();
    const nm = ap.getByRole('textbox', { name: 'Name of the new project' });
    await nm.waitFor();
    await shot('new-name');
    await nm.fill('brand-new');
    await ap.getByRole('button', { name: 'Create', exact: true }).tap();
    await page.getByRole('button', { name: 'Plan mode: New app' }).waitFor();
    check(await page.getByRole('button', { name: 'Plan mode: New app' }).getAttribute('aria-pressed') === 'true', 'a new project lands on Plan with New app');
    const made = path.join(HOME, 'Documents', 'work', 'haunted-house', 'brand-new');
    check(fs.existsSync(path.join(made, '.git')), 'the new project folder was made inside the browsed folder and has git');
    await shot('new-plan');
    // The same name again is refused in plain words and the sheet stays open.
    await page.locator('#nav-open').tap();
    await page.locator('#nav .app-navtop', { hasText: 'Add a project' }).tap();
    await ap.getByRole('button', { name: 'New project' }).tap();
    await nm.fill('brand-new');
    await ap.getByRole('button', { name: 'Create', exact: true }).tap();
    await ap.getByText('A folder named brand-new is already here.').waitFor();
    check(await ap.isVisible(), 'an existing name is refused in plain words and the sheet stays open');
    await shot('new-refused');
    // Just chat: a folder to talk in. It lands on a chat; Plan, Runs and Board are hidden; Files stays.
    await nm.fill('talk-room');
    await ap.getByRole('radio', { name: /Just chat/ }).check();
    await shot('new-chat-type');
    await ap.getByRole('button', { name: 'Create', exact: true }).tap();
    await page.locator('#view-chat').waitFor({ state: 'visible' });
    const tabs = async () => page.evaluate(() => [...document.querySelectorAll('#bottomtabs [data-tab]')].filter((b) => !b.hidden && getComputedStyle(b).display !== 'none').map((b) => b.dataset.tab));
    check(JSON.stringify(await tabs()) === '["chat","files"]', `a chat project shows only Chat and Files (${await tabs()})`);
    check(fs.existsSync(path.join(HOME, 'Documents', 'work', 'haunted-house', 'talk-room', '.git')), 'a chat project has git too');
    check(fs.readFileSync(path.join(HOME, 'Documents', 'work', 'haunted-house', 'talk-room', '.prism', 'prism.toml'), 'utf8').includes('kind = "chat"'), 'the kind is kept in the project\'s own config');
    await shot('chat-project');
    await page.locator('#chat-more').tap();
    await page.getByRole('button', { name: 'Start an app here' }).tap();
    await page.getByRole('button', { name: 'Plan mode: New app' }).waitFor();
    check(JSON.stringify(await tabs()) === '["chat","runs","files","plan","board"]', `Start an app here brings the app screens back (${await tabs()})`);
    check(!fs.readFileSync(path.join(HOME, 'Documents', 'work', 'haunted-house', 'talk-room', '.prism', 'prism.toml'), 'utf8').includes('kind = "chat"'), 'the chat kind is cleared');
    await shot('chat-to-app');
    await ctx.close();

    // A real scroll gesture over the list. Playwright's mobile WebKit can only tap (no drag, no
    // wheel), so the same iPhone-size window without mobile emulation turns the wheel: the list
    // under the pointer scrolls, and the sheet and its head and foot do not move.
    const ctx2 = await browser.newContext({ viewport: devices['iPhone 15'].viewport, colorScheme: 'light' });
    const p2 = await ctx2.newPage();
    p2.on('pageerror', (e) => { console.error('page error', e); process.exitCode = 1; });
    await p2.goto(`http://127.0.0.1:${port}/`).catch(() => p2.goto(`http://127.0.0.1:${port}/`));
    await p2.locator('#nav-open').click();
    await p2.locator('#nav .app-navtop', { hasText: 'Add a project' }).click();
    const ap2 = p2.locator('#add-project');
    await ap2.locator('.app-likelysum', { hasText: '(12)' }).waitFor();
    await ap2.getByRole('button', { name: 'Folder Documents' }).click();
    await p2.waitForFunction(() => document.querySelector('#add-project [aria-current="page"]')?.textContent.trim() === 'Documents');
    const list2 = ap2.getByRole('list', { name: 'Folders' });
    const where = () => ap2.evaluate((d) => ({ list: d.querySelector('[aria-label="Folders"]').scrollTop, body: d.querySelector('.ui-dialog-body').scrollTop,
      head: d.querySelector('.app-fcrumbs').getBoundingClientRect().top, foot: d.querySelector('.ui-dialog-foot').getBoundingClientRect().top }));
    const w0 = await where();
    const box = await list2.boundingBox();
    await p2.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    await p2.mouse.wheel(0, 400);
    await p2.waitForFunction(() => document.querySelector('#add-project [aria-label="Folders"]').scrollTop > 0, null, { timeout: 5000 }).catch(() => {});
    const w1 = await where();
    check(w1.list > 0 && w1.body === w0.body && w1.head === w0.head && w1.foot === w0.foot, `a wheel over the list scrolls the list only (${JSON.stringify([w0, w1])})`);
    await ctx2.close();

    // ---- set up by itself, nothing of .prism in git, the failure banner, and removing ----
    const ctx3 = await browser.newContext({ ...devices['iPhone 15'], deviceScaleFactor: 2, colorScheme: 'light' });
    const p3 = await ctx3.newPage();
    p3.on('pageerror', (e) => { console.error('page error', e); process.exitCode = 1; });
    const shot3 = async (name) => { if (SHOTS) await p3.screenshot({ path: `${SHOTS}/${name}.png` }); };
    await p3.goto(`http://127.0.0.1:${port}/`).catch(() => p3.goto(`http://127.0.0.1:${port}/`));
    await p3.waitForFunction(() => rpc.up && app.loaded);
    const addRpc = (dir) => p3.evaluate(async (dir) => { const r = await rpc.call('projects.add', { path: dir }); await loadProjects(); return r; }, dir);
    const openProject = async (name) => {
      await p3.locator('#nav-open').tap();
      await p3.locator('#nav .app-navproject', { hasText: new RegExp(`^${name}$`) }).tap();
      await p3.locator('#view-chat').waitFor({ state: 'visible' });
    };
    // A git repo: added and chatted in, git sees only .prism/.gitignore.
    await addRpc(D('gitproj'));
    await openProject('gitproj');
    await p3.locator('#message').fill('hello there');
    await p3.locator('#send').tap();
    await p3.locator('#transcript').getByText('echo hello there').waitFor({ timeout: 20000 });
    const porcelain = execFileSync('git', ['status', '--porcelain', '--untracked-files=all'], { cwd: D('gitproj') }).toString().trim();
    check(porcelain === '?? .prism/.gitignore', `after a chat, git sees nothing of .prism but its .gitignore (${JSON.stringify(porcelain)})`);
    // An older .prism without a .gitignore gets one when opened; a person's own is left alone.
    await openProject('blog');
    await p3.waitForFunction(() => app.summaries.get(app.project)?.setup === true);
    check(fs.readFileSync(P('projects', 'blog', '.prism', '.gitignore'), 'utf8') === GITIGNORE, 'an older .prism gets its .gitignore when the project is opened');
    await openProject('shop');
    await p3.waitForTimeout(500);
    check(fs.readFileSync(P('projects', 'shop', '.prism', '.gitignore'), 'utf8') === 'mine/\n', "a person's own .prism/.gitignore is left untouched");
    // A folder Prism cannot write in: one banner with the reason, the app screens greyed, the
    // message box greyed with the same reason, and no stacked errors however often the link drops.
    const lr = await addRpc(D('locked'));
    check(lr.initialised === false && /can't write in this folder/.test(lr.setup_error), `a read-only folder is listed but not set up (${lr.setup_error})`);
    await openProject('locked');
    const banner = p3.locator('#setup-banner');
    await banner.waitFor();
    check((await banner.innerText()).includes("Prism can't write in this folder"), 'the banner names the reason');
    for (let i = 0; i < 3; i++) {
      await p3.evaluate(() => { window.__old = rpc.ws; rpc.ws.close(); });
      await p3.waitForFunction(() => rpc.up && rpc.ws !== window.__old, null, { timeout: 15000 });
      await p3.waitForTimeout(400);
    }
    check(await p3.locator('#setup-banner').count() === 1, 'one banner after three reconnects');
    check(await p3.locator('#transcript .app-note.error').count() === 0, 'no error rows in the chat after three reconnects');
    const off = await p3.evaluate(() => [...document.querySelectorAll('#bottomtabs [data-tab]')].filter((b) => b.getAttribute('aria-disabled') === 'true').map((b) => b.dataset.tab).sort());
    check(JSON.stringify(off) === '["board","plan","runs"]', `Plan, Board and Runs are greyed (${off})`);
    check(await p3.locator('#message').isDisabled() && /can't write in this folder/.test(await p3.locator('#message').getAttribute('placeholder')), 'the message box is greyed with the reason');
    await shot3('setup-failed');
    // Greyed with aria-disabled, so Playwright calls it not enabled; a finger still taps it.
    await p3.locator('#bottomtabs [data-tab="plan"]').tap({ force: true });
    const why = p3.locator('#setup-why');
    await why.waitFor();
    check((await why.innerText()).includes("can't write in this folder") && await why.getByRole('button', { name: 'Try again' }).count() === 1, 'a greyed tab says why and offers Try again');
    check(await p3.evaluate(() => app.tab) === 'chat', 'the greyed tab does not open');
    await shot3('setup-why');
    fs.chmodSync(D('locked'), 0o755);
    await why.getByRole('button', { name: 'Try again' }).tap();
    await banner.waitFor({ state: 'detached' });
    check(fs.existsSync(D('locked', '.prism', 'prism.toml')), 'Try again sets the folder up once it can be written');
    const off2 = await p3.evaluate(() => [...document.querySelectorAll('#bottomtabs [data-tab]')].filter((b) => b.getAttribute('aria-disabled') === 'true').length);
    check(off2 === 0 && !(await p3.locator('#message').isDisabled()), 'the tabs and the message box come alive');
    // A folder of repos: set up, one note naming the repos, what needs git at the top greyed,
    // a chat works and never makes the folder a repo, and a repo is added as its own project.
    await addRpc(D('umbrella'));
    await openProject('umbrella');
    await banner.waitFor();
    const ub = await banner.innerText();
    check(ub.includes('This folder holds git repos: lib, poc') && await banner.getByRole('button', { name: /^Add (lib|poc) as a project$/ }).count() === 2, `the banner lists both repos with an Add button each (${ub})`);
    const offU = await p3.evaluate(() => [...document.querySelectorAll('#bottomtabs [data-tab]')].filter((b) => b.getAttribute('aria-disabled') === 'true').map((b) => b.dataset.tab).sort());
    check(JSON.stringify(offU) === '["board","plan","runs"]', `Plan, Board and Runs are greyed in a folder of repos (${offU})`);
    await p3.locator('#message').fill('look around');
    await p3.locator('#send').tap();
    await p3.locator('#transcript').getByText('echo look around').waitFor({ timeout: 20000 });
    check(!fs.existsSync(D('umbrella', '.git')), 'a chat turn never makes the folder of repos a repo');
    check(await p3.locator('#setup-banner').count() === 1, 'still one banner');
    await p3.locator('#bottomtabs [data-tab="files"]').tap();
    const chg = p3.locator('#view-files .app-segbtn', { hasText: 'Changes' });
    await chg.waitFor();
    check(await chg.getAttribute('aria-disabled') === 'true', 'Changes is greyed in a folder of repos');
    await shot3('umbrella');
    await banner.getByRole('button', { name: 'Add poc as a project' }).tap();
    await p3.waitForFunction(() => app.projects.some((p) => p.name === 'poc') && app.project.endsWith('/poc'));
    check(fs.existsSync(D('umbrella', 'poc', '.prism', 'prism.toml')), 'Add poc as a project adds it, set up');
    await p3.waitForTimeout(300);
    check(await p3.locator('#setup-banner').count() === 0 && !fs.existsSync(D('umbrella', '.git')), 'the repo shows no banner; the folder of repos is still not a repo');
    // Remove by a long press on the project in the menu: three choices, "leave it" picked.
    for (const d of ['keepme', 'binme', 'dropme']) await addRpc(D(d));
    const touch = (loc, type) => loc.evaluate((el, type) => {
      const r = el.getBoundingClientRect();
      const t = { identifier: 5, target: el, clientX: r.x + 20, clientY: r.y + r.height / 2 };
      const ev = new Event(type, { bubbles: true, cancelable: true });
      ev.touches = type === 'touchend' ? [] : [t]; ev.changedTouches = [t];
      el.dispatchEvent(ev);
    }, type);
    const longPress = async (name) => {
      // The menu stays open after a remove (the list is drawn again in place).
      if (await p3.locator('#nav').isHidden()) await p3.locator('#nav-open').tap();
      const it = p3.locator('#nav .app-navproject', { hasText: new RegExp(`^${name}$`) });
      await it.waitFor();
      await touch(it, 'touchstart'); await p3.waitForTimeout(650); await touch(it, 'touchend');
      const rm = p3.locator('#remove-project');
      await rm.waitFor({ timeout: 3000 });
      return rm;
    };
    let rm = await longPress('keepme');
    const choices = await rm.getByRole('radio').evaluateAll((rs) => rs.map((r) => [r.closest('label').innerText.split('\n')[0].trim(), r.checked]));
    check(JSON.stringify(choices) === JSON.stringify([['Leave the folder as it is', true], ['Move the folder to the trash', false], ['Delete the folder permanently', false]]), `a long press opens Remove with three choices, leave it picked (${JSON.stringify(choices)})`);
    await shot3('remove-dialog');
    await rm.getByRole('button', { name: 'Remove', exact: true }).tap();
    await p3.waitForFunction(() => !app.projects.some((p) => p.name === 'keepme'));
    check(fs.existsSync(D('keepme', '.prism')), 'leave it: off the list, the folder stays');
    rm = await longPress('binme');
    await rm.getByRole('radio', { name: /Move the folder to the trash/ }).check();
    await rm.getByRole('button', { name: 'Remove', exact: true }).tap();
    await p3.waitForFunction(() => !app.projects.some((p) => p.name === 'binme'));
    const trash = path.join(HOME, '.local', 'share', 'Trash');
    check(!fs.existsSync(D('binme')) && fs.existsSync(path.join(trash, 'files', 'binme', '.prism'))
      && fs.readFileSync(path.join(trash, 'info', 'binme.trashinfo'), 'utf8').includes(`Path=${fs.realpathSync(D())}/binme`), 'trash: the folder is in the trash with its .trashinfo');
    rm = await longPress('dropme');
    await rm.getByRole('radio', { name: /Delete the folder permanently/ }).check();
    await rm.getByRole('button', { name: 'Remove', exact: true }).tap();
    const sure = p3.locator('#confirm');
    await sure.waitFor();
    const sureText = await sure.innerText();
    check(sureText.includes('dropme') && sureText.includes(fs.realpathSync(D('dropme'))), 'deleting asks again, naming the folder and its path');
    await shot3('remove-delete-confirm');
    await sure.getByRole('button', { name: 'Delete permanently' }).tap();
    await p3.waitForFunction(() => !app.projects.some((p) => p.name === 'dropme'));
    check(!fs.existsSync(D('dropme')), 'delete: the folder is gone');
    await ctx3.close();
    // A right-click on a project in the menu (a mouse) opens the same dialog.
    const ctx4 = await browser.newContext({ viewport: { width: 1280, height: 800 }, colorScheme: 'light' });
    const p4 = await ctx4.newPage();
    p4.on('pageerror', (e) => { console.error('page error', e); process.exitCode = 1; });
    await p4.goto(`http://127.0.0.1:${port}/`).catch(() => p4.goto(`http://127.0.0.1:${port}/`));
    await p4.waitForFunction(() => rpc.up && app.loaded);
    await p4.locator('#nav-open').click();
    await p4.locator('#nav .app-navproject', { hasText: /^gitproj$/ }).click({ button: 'right' });
    const rm4 = p4.locator('#remove-project');
    await rm4.waitFor({ timeout: 3000 });
    check(await rm4.getByRole('radio').count() === 3 && await rm4.getByRole('radio', { name: /Leave the folder as it is/ }).isChecked(), 'a right-click opens Remove with three choices, leave it picked');
    await rm4.getByRole('button', { name: 'Cancel' }).click();
    check(await p4.evaluate(() => app.projects.some((p) => p.name === 'gitproj')), 'Cancel removes nothing');
    await ctx4.close();
  } finally {
    await browser.close();
    if (server) server.kill();
  }
})().catch((e) => { console.error(e); process.exitCode = 1; if (server) server.kill(); });
