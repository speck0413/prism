// Add a project on an iPhone (WebKit): a home folder with more folders than fit on the screen and
// a folder of git projects (so "Projects found" has plenty to show). The folder list must keep
// its room and scroll; the breadcrumbs, the ".." row and the filter move around; one folder is
// added. `node folders.cjs tree DIR` only makes the folder tree (the demo uses it too).
const fs = require('fs');
const path = require('path');
const { spawn } = require('child_process');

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
      { stdio: ['ignore', 'pipe', 'inherit'], env: { ...process.env, HOME } });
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

(async () => {
  tree(HOME);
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
    await page.locator('#setup-sheet').getByText("This folder isn't set up yet").waitFor();
    check(true, 'the folder is added (it asks to set it up)');
    // Start a new project in the folder being browsed: name it, Create, land on Plan with New app.
    await page.locator('#setup-sheet').getByRole('button', { name: 'Not now' }).tap();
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
  } finally {
    await browser.close();
    if (server) server.kill();
  }
})().catch((e) => { console.error(e); process.exitCode = 1; if (server) server.kill(); });
