// Prism web app: one page, no build step. It speaks the `prism rpc` protocol (docs/REMOTE.md)
// over a WebSocket at /ws; one JSON-RPC message per text frame.
'use strict';

// ------------------------------------------------------------------ small helpers
const $ = (sel, el = document) => el.querySelector(sel);
function h(tag, attrs, ...kids) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v === null || v === undefined || v === false) continue;
    if (k === 'class') el.className = v;
    else if (k === 'html') el.innerHTML = v;
    else if (k.startsWith('on')) el.addEventListener(k.slice(2), v);
    else el.setAttribute(k, v === true ? '' : v);
  }
  for (const k of kids.flat()) if (k !== null && k !== undefined && k !== false) el.append(k);
  return el;
}
// setKids skips what h() skips (null, undefined, false), so a missing piece never shows as the word "null".
const setKids = (el, ...kids) => el.replaceChildren(...kids.flat().filter((k) => k !== null && k !== undefined && k !== false));
const ICONS = {
  home: '<path d="M4 11l8-7 8 7"/><path d="M6 10v10h12V10"/>',
  chat: '<path d="M4 5h16v11H9l-5 4z"/>',
  runs: '<path d="M5 6h14M5 12h14M5 18h9"/><path d="M17 16l3 2-3 2z"/>',
  settings: '<path d="M4 7h10M18 7h2M4 17h4M12 17h8"/><circle cx="16" cy="7" r="2"/><circle cx="10" cy="17" r="2"/>',
  plan: '<rect x="4" y="4" width="7" height="9" rx="1"/><rect x="13" y="4" width="7" height="6" rx="1"/><rect x="13" y="12" width="7" height="8" rx="1"/><rect x="4" y="15" width="7" height="5" rx="1"/>',
  person: '<circle cx="12" cy="8" r="3.5"/><path d="M5 20c1-4 4-6 7-6s6 2 7 6"/>',
  error: '<circle cx="12" cy="12" r="8.5"/><path d="M9 9l6 6M15 9l-6 6"/>',
  running: '<circle cx="12" cy="12" r="8.5"/><path d="M10 8.5l5 3.5-5 3.5z"/>',
  idle: '<circle cx="12" cy="12" r="8.5"/><path d="M8.5 12h7"/>',
  info: '<circle cx="12" cy="12" r="8.5"/><path d="M12 11v5M12 8h.01"/>',
  warning: '<path d="M12 4l9 16H3z"/><path d="M12 10v4M12 17h.01"/>',
  lock: '<rect x="5" y="11" width="14" height="9" rx="1.5"/><path d="M8 11V8a4 4 0 018 0v3"/>',
  link: '<path d="M10 14l4-4"/><path d="M8 12l-2 2a3 3 0 004 4l2-2M16 12l2-2a3 3 0 00-4-4l-2 2"/>',
  ok: '<circle cx="12" cy="12" r="8.5"/><path d="M8.5 12.5l2.5 2.5 4.5-5"/>',
  send: '<path d="M4 12l16-8-6 16-2-6z"/>',
  stop: '<rect x="6" y="6" width="12" height="12" rx="1.5"/>',
  list: '<path d="M8 6h12M8 12h12M8 18h12"/><path d="M4 6h.01M4 12h.01M4 18h.01"/>',
  plus: '<path d="M12 5v14M5 12h14"/>',
  files: '<path d="M4 6h6l2 2h8v11H4z"/>',
  file: '<path d="M6 3h8l4 4v14H6z"/><path d="M14 3v4h4"/>',
  table: '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M3 9h18M3 14h18M10 9v11"/>',
  slides: '<rect x="3" y="4" width="18" height="13" rx="2"/><path d="M12 17v4M8 21h8M7 12l3-3 3 3 4-5"/>',
  document: '<path d="M6 3h12v18H6zM9 8h6M9 12h6M9 16h4"/>',
  image: '<rect x="4" y="5" width="16" height="14" rx="1.5"/><circle cx="9" cy="10" r="1.5"/><path d="M4 17l5-4 4 3 3-2 4 3"/>',
  copy: '<rect x="9" y="9" width="11" height="11" rx="2"/><path d="M15 9V6a2 2 0 00-2-2H6a2 2 0 00-2 2v7a2 2 0 002 2h3"/>',
  back: '<path d="M15 5l-7 7 7 7"/>',
  down: '<path d="M12 5v13"/><path d="M6 13l6 6 6-6"/>',
  up: '<path d="M12 19V6"/><path d="M6 11l6-6 6 6"/>',
  close: '<path d="M6 6l12 12M18 6L6 18"/>',
  search: '<circle cx="11" cy="11" r="6.5"/><path d="M16 16l4.5 4.5"/>',
  more: '<path d="M6 12h.01M12 12h.01M18 12h.01"/>',
  clip: '<path d="M8 12l6-6a3 3 0 014 4l-8 8a5 5 0 01-7-7l7-7"/>',
  think: '<path d="M9 18h6M10 21h4"/><path d="M12 3a6 6 0 00-3.5 10.9c.6.5 1 1.2 1 2.1h5c0-.9.4-1.6 1-2.1A6 6 0 0012 3z"/>',
  edit: '<path d="M4 20h4L19 9l-4-4L4 16z"/><path d="M13 7l4 4"/>',
  undo: '<path d="M9 14l-5-5 5-5"/><path d="M4 9h10a6 6 0 010 12h-3"/>',
  target: '<circle cx="12" cy="12" r="7"/><circle cx="12" cy="12" r="2"/><path d="M12 2v3M12 19v3M2 12h3M19 12h3"/>',
  board: '<rect x="3" y="4" width="5" height="16" rx="1"/><rect x="10" y="4" width="5" height="11" rx="1"/><rect x="17" y="4" width="4" height="7" rx="1"/>',
};
const icon = (name, cls = 'app-icon') =>
  h('span', { class: 'app-icon-wrap', 'aria-hidden': 'true', html: `<svg class="${cls}" viewBox="0 0 24 24">${ICONS[name]}</svg>` });
// Same rule as core `text::usd`: cents from one cent up, four decimals below, "<$0.0001" under that.
const usd = (v) => {
  v = Math.max(Number(v) || 0, 0);
  if (v === 0) return '$0.00';
  if (v >= 0.01) return '$' + v.toFixed(2);
  if (v >= 0.00005) return '$' + v.toFixed(4);
  return '<$0.0001';
};
function ago(ms) {
  const s = Math.max(0, (Date.now() - ms) / 1000);
  if (s < 45) return 'just now';
  if (s < 3600) return `${Math.max(1, Math.floor(s / 60))} min ago`;
  if (s < 86400) return `${Math.floor(s / 3600)} h ago`;
  const d = Math.floor(s / 86400);
  return `${d} day${d === 1 ? '' : 's'} ago`;
}
const newCid = () => 'w' + Date.now().toString(36) + Math.random().toString(36).slice(2, 8);
// A short notice sits just above the message box (or the tab bar), never over the top bar or
// the panel; only the newest shows, and it goes after about 2 s.
// `cls`: a kind of notice that can be taken back (see show()).
function toast(text, cls) {
  // Placed by `top`, from the message box's own rectangle (the same coordinates whatever the
  // keyboard or the viewport does), and placed again every frame while it shows, so a box that
  // grows or a view drawn anew never ends up under it.
  const box = $('#toasts');
  const t = h('div', { class: 'ui-toast' + (cls ? ` ${cls}` : ''), role: 'status' }, text);
  setKids(box, t);
  box.style.bottom = 'auto';
  const place = () => {
    if (!t.isConnected) return;
    const anchor = ['.app-box', '.ui-bottombar'].map((q) => $(q)).find((el) => el && el.offsetParent !== null);
    const top = anchor ? anchor.getBoundingClientRect().top : innerHeight;
    box.style.top = `${Math.max(8, top - box.offsetHeight - 6)}px`;
    requestAnimationFrame(place);
  };
  place();
  setTimeout(() => t.remove(), 2000);
}

// ------------------------------------------------------------------ the connection
// One WebSocket, reconnected with a pause that starts at 0.5 s and doubles up to 8 s. Calls made
// while it is down fail at once with `link: true`; the views reload when it is back. A phone
// that was locked can leave the socket open but dead (nothing goes out, no close ever comes), so
// a call that gets no answer in 15 s, or a check of 3 s when the page comes back to the front,
// counts as a dead link: the socket is dropped and made anew, and the calls fail with `link: true`.
// Long calls (a stream, an update, a build) wait as long as they need.
const LONG_CALLS = /^(session\.attach|updates\.|build\.|projects\.clone|checkup|remote\.|modelserver\.(test|save)|run$|plan\.(start|send)|ws\.watch|cards\.ask)/;
const rpc = {
  ws: null, next: 1, pending: new Map(), streams: new Map(), up: false, wait: 500, listeners: [], downListeners: [],
  heard: Date.now(), born: 0, timer: 0, notes: [],
  connect() {
    const ws = new WebSocket(`${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/ws`);
    this.ws = ws;
    this.born = Date.now();
    ws.onopen = async () => {
      if (this.ws !== ws) return;
      this.wait = 500;
      try {
        await this.call('hello', { protocol: 1, signin: false });
      } catch (e) { if (e.link) return; /* an older or newer prism still answers the rest */ }
      if (this.ws !== ws) return;
      this.up = true;
      setLink(null);
      for (const n of this.notes.splice(0)) this.call('client.note', n, null, 3000).catch(() => {});
      for (const f of this.listeners) f();
      status();
    };
    ws.onmessage = (ev) => {
      if (this.ws !== ws) return;
      this.heard = Date.now();
      let msg;
      try { msg = JSON.parse(ev.data); } catch (e) { return; }
      if (msg.method) {
        const s = this.streams.get(msg.params && msg.params.stream);
        if (s) s(msg.method, msg.params);
        return;
      }
      const p = this.pending.get(msg.id);
      if (!p) return;
      this.pending.delete(msg.id);
      this.streams.delete(msg.id);
      clearTimeout(p.timer);
      if (msg.error) p.reject(Object.assign(new Error(msg.error.message), { type: msg.error.data?.type, summary: msg.error.data?.summary, action: msg.error.data?.action, harness: msg.error.data?.harness }));
      else p.resolve(msg.result);
    };
    ws.onclose = () => this.lost(ws);
  },
  // The link is gone (closed, or found dead): fail the calls, tell the views, try again soon.
  lost(ws) {
    if (this.ws !== ws) return;
    this.up = false;
    this.ws = null;
    for (const [, p] of this.pending) { clearTimeout(p.timer); p.reject(Object.assign(new Error('link down'), { link: true })); }
    this.pending.clear();
    this.streams.clear();
    setLink('Reconnecting…', 'needsYou');
    // Removed from the paired browsers (or a new recipe asks for pairing): the pair page.
    fetch('/api/projects').then((r) => { if (r.status === 401) location.reload(); }, () => {});
    for (const f of this.downListeners) f();
    this.timer = setTimeout(() => this.connect(), this.wait);
    this.wait = Math.min(this.wait * 2, 8000);
  },
  // A link that does not answer: report it (once it is back), close it, and go on as if it closed.
  drop(ws, kind, extra) {
    this.note(kind, { ...extra, ready: ws.readyState, up: this.up });
    ws.onclose = null;
    try { ws.close(); } catch (e) { /* already gone */ }
    this.lost(ws);
  },
  // One line for the server's log, sent when a link is up: kind, ages and states, never text.
  note(kind, extra) {
    if (this.notes.length >= 5) return;
    this.notes.push({
      kind, idle_ms: Date.now() - this.heard, visible: !document.hidden,
      standalone: !!((window.matchMedia && matchMedia('(display-mode: standalone)').matches) || navigator.standalone),
      outbox: typeof chat === 'object' && chat.outbox ? chat.outbox.length : 0, ...extra,
    });
  },
  // The page is in front again (or the network is back): is the link alive?
  wake(why) {
    if (!this.ws) { clearTimeout(this.timer); this.wait = 500; this.connect(); return; }
    if (this.up) this.check(why);
    else if (Date.now() - this.born > 5000) this.drop(this.ws, 'stuck', { age_ms: Date.now() - this.born });
  },
  check(kind) {
    return this.call('client.note', { kind: 'ping' }, null, 3000).then(() => true, () => false);
  },
  call(method, params, onNote, ms) {
    const ws = this.ws;
    if (!ws || ws.readyState !== WebSocket.OPEN) {
      return Promise.reject(Object.assign(new Error('link down'), { link: true }));
    }
    const id = this.next++;
    const limit = ms === undefined ? (LONG_CALLS.test(method) ? 0 : method === 'session.start' ? 45000 : 15000) : ms;
    return new Promise((resolve, reject) => {
      const p = { resolve, reject, timer: 0 };
      if (limit) {
        const at = Date.now();
        p.timer = setTimeout(() => { if (this.ws === ws && this.pending.has(id)) this.drop(ws, 'timeout', { method, age_ms: Date.now() - at }); }, limit);
      }
      this.pending.set(id, p);
      if (onNote) this.streams.set(id, onNote);
      ws.send(JSON.stringify({ jsonrpc: '2.0', id, method, params: params || {} }));
    });
  },
  onUp(f) { this.listeners.push(f); },
  onDown(f) { this.downListeners.push(f); },
};
for (const ev of ['pageshow', 'online']) addEventListener(ev, () => rpc.wake(ev));
document.addEventListener('visibilitychange', () => { if (!document.hidden) rpc.wake('visible'); });
function setLink(text, st) {
  const el = $('#link');
  el.textContent = text || '';
  if (text) el.dataset.status = st || 'waiting'; else delete el.dataset.status;
}

// ------------------------------------------------------------------ app state and shell
// The tabs of the bottom bar; Home and Settings live in the menu panel.
const TABS = [
  ['chat', 'Chat'], ['runs', 'Runs'], ['files', 'Files'], ['plan', 'Plan'], ['board', 'Board'],
];
const saved = JSON.parse(localStorage.getItem('prism.view') || '{}');
const app = {
  tab: TABS.some(([t]) => t === saved.tab) ? saved.tab : 'home',
  project: saved.project || '',
  projects: [], summaries: new Map(), window: 200000, filter: 'all', search: '', loaded: false,
};
function save() {
  localStorage.setItem('prism.view', JSON.stringify({ tab: app.tab, project: app.project }));
}
function projectName(path) {
  const p = app.projects.find((x) => x.path === path);
  return p ? p.name : (path.split(/[\\/]/).filter(Boolean).pop() || path);
}

function buildTabs() {
  const top = $('#toptabs');
  const bottom = $('#bottomtabs');
  for (const [id, label] of TABS) {
    top.append(h('button', { class: 'ui-tab', type: 'button', 'data-tab': id, onclick: () => show(id) }, label));
    bottom.append(h('button', { class: 'ui-bottombar-item', type: 'button', 'data-tab': id, 'aria-label': label, onclick: () => show(id) },
      h('span', { 'aria-hidden': 'true', html: `<svg viewBox="0 0 24 24">${ICONS[id]}</svg>` }), h('span', {}, label)));
  }
}
// A chat project is a folder to talk in: the screens for building an app stay out of its way.
const APP_ONLY = ['plan', 'runs', 'board'];
function isChatProject(path) { const s = app.summaries.get(path); return !!s && s.kind === 'chat'; }
// A project is set up for Prism when it is added (or first used). When that failed (a folder
// Prism cannot write in), the sentence why: one banner says it, and what needs the setup is greyed.
function setupFailed(path) { const s = path && app.summaries.get(path); return s && s.setup === false ? (s.setup_error || "This folder isn't set up for Prism.") : null; }
const setupHidden = new Set(); // banners closed with ×: back after a reload
// A folder of git repos that is not one itself (an umbrella): builds, runs, Undo and Changes work
// per repo, so those wait for a repo added as its own project.
function innerRepos(path) { const s = path && app.summaries.get(path); return (s && s.setup !== false && s.inner_repos) || []; }
const UMBRELLA_WHY = 'This folder holds git repos but is not one itself. Builds, runs and Changes work per repo: add a repo as its own project.';
// Why Plan, Board and Runs are greyed here, if they are.
function appOff(path) { return setupFailed(path) || (innerRepos(path).length ? UMBRELLA_WHY : null); }
async function addRepo(r) {
  let a;
  try { a = await rpc.call('projects.add', { path: r.path }); } catch (e) { toast(e.link ? 'Reconnecting. Try again in a moment.' : e.message || "That folder couldn't be added."); return; }
  const d = $('#setup-why');
  if (d) d.close();
  await loadProjects();
  toast(`${a.name} added`); setProject(a.path); renderNav(); show('chat');
}
async function retrySetup() {
  const path = app.project;
  const d = $('#setup-why');
  if (d) d.close();
  await loadProjects();
  const why = setupFailed(path);
  if (why) { toast(why); return; }
  toast('This folder is set up for Prism');
  show(app.tab);
}
// One banner per project, at most: setup failed (red, Try again), or a folder of repos (a note,
// one Add button per repo). Drawn again only when its words change, so it never stacks.
function setupBanner() {
  const here = app.tab !== 'home' && app.project;
  const why = here && setupFailed(app.project);
  const repos = here && !why ? innerRepos(app.project) : [];
  let b = $('#setup-banner');
  if ((!why && !repos.length) || setupHidden.has(app.project)) { if (b) b.remove(); return; }
  const text = why ? `${why} Plans, runs, the board and chats need it.`
    : `This folder holds git repos: ${repos.map((r) => r.name).join(', ')}. Builds, Undo and Changes work per repo — add a repo as its own project to use them.`;
  if (b && b.dataset.text === text) return;
  if (b) b.remove();
  const acts = why ? [h('button', { class: 'ui-btn', type: 'button', onclick: retrySetup }, 'Try again')]
    : repos.map((r) => h('button', { class: 'ui-btn', type: 'button', onclick: () => addRepo(r) }, `Add ${r.name} as a project`));
  b = h('div', { id: 'setup-banner', class: 'app-setupbanner', role: 'status', 'data-status': why ? 'error' : 'info', 'data-text': text },
    icon(why ? 'warning' : 'info'), h('span', { class: 'grow' }, text),
    h('button', { class: 'ui-btn ui-btn-quiet app-round', type: 'button', 'aria-label': 'Hide this message', onclick: () => { setupHidden.add(app.project); setupBanner(); } }, '×'),
    h('span', { class: 'app-setupacts' }, acts));
  $('#main').prepend(b);
}
// A greyed tab tapped: why, and what to do about it.
function setupWhy() {
  const why = setupFailed(app.project);
  if (why) {
    sheet('setup-why', 'Set up for Prism first', h('p', {}, why),
      [h('button', { class: 'ui-btn', type: 'button', onclick: () => $('#setup-why').close() }, 'Close'),
        h('button', { class: 'ui-btn ui-btn-primary', type: 'button', onclick: retrySetup }, 'Try again')]);
    return;
  }
  sheet('setup-why', 'This works per repo', h('p', {}, UMBRELLA_WHY),
    [h('button', { class: 'ui-btn', type: 'button', onclick: () => $('#setup-why').close() }, 'Close'),
      ...innerRepos(app.project).map((r) => h('button', { class: 'ui-btn ui-btn-primary', type: 'button', onclick: () => addRepo(r) }, `Add ${r.name}`))]);
}
function show(tab) {
  if (APP_ONLY.includes(tab) && isChatProject(app.project)) tab = 'chat';
  if (APP_ONLY.includes(tab) && appOff(app.project)) {
    if (app.tab !== tab && app.loaded && document.querySelector(`[data-tab="${tab}"][aria-disabled="true"]`)) setupWhy();
    tab = 'chat';
  }
  // A harness notice from Check setup is about Settings: the chat has its own setup card.
  if (tab !== 'settings') for (const t of document.querySelectorAll('#toasts .app-toast-setup')) t.remove();
  app.tab = tab;
  save();
  crumbs();
  for (const el of document.querySelectorAll('[data-tab]')) {
    if (el.dataset.tab === tab) el.setAttribute('aria-current', 'page'); else el.removeAttribute('aria-current');
  }
  for (const s of document.querySelectorAll('#main > section')) s.hidden = s.dataset.view !== tab;
  if (tab === 'home') renderHome();
  if (tab === 'chat') { const t = chat.el; if (t && chat.follow && t.clientHeight) t.scrollTop = t.scrollHeight; openChat(); }
  if (tab === 'runs') openRuns();
  if (tab === 'files') openFiles();
  if (tab === 'settings') openSettings();
  if (tab === 'plan') openPlan();
  if (tab === 'board' && typeof openBoard === 'function') openBoard();
}
function setProject(path) {
  app.project = path;
  save();
  crumbs();
}

// ------------------------------------------------------------------ the menu panel
// Home, then Project > Chat > Topic (each layer folds and remembers it), then Settings. It
// slides in from the left: the menu button, or a swipe from the left edge.
const nav = { open: new Set(JSON.parse(localStorage.getItem('prism.nav') || '[]')), chats: new Map() };
function navSave() { localStorage.setItem('prism.nav', JSON.stringify([...nav.open])); }
function navShow(on) {
  const el = $('#nav');
  el.hidden = !on;
  $('#nav-scrim').hidden = !on;
  $('#nav-open').setAttribute('aria-expanded', String(on));
  if (on) {
    if (app.project) nav.open.add(app.project);
    renderNav();
    navLoad();
    const f = $('#nav .app-navitem.here') || $('#nav button');
    if (f) f.focus({ preventScroll: true });
  }
}
let navSeq = 0;
async function navLoad() {
  const mine = ++navSeq; // an answer that arrives after a newer request is older news: dropped
  await Promise.all(app.projects.filter((p) => nav.open.has(p.path) && !p.missing).map(async (p) => {
    try {
      const list = (await rpc.call('chats', { path: p.path })).chats || [];
      if (mine === navSeq) nav.chats.set(p.path, list);
    } catch (e) { /* kept as it was */ }
  }));
  if (mine === navSeq && !$('#nav').hidden) renderNav();
}
// Running yellow, needs you red, failed red, held by a usage limit purple, the rest grey.
const NAV_STATE = { running: 'running', needs_you: 'needsYou', failed: 'error', held: 'usage' };
function renderNav() {
  const el = $('#nav');
  const here = chat.topics && chat.topics.chat;
  const fold = (key, label) => {
    const on = nav.open.has(key);
    return h('button', {
      class: 'ui-btn ui-btn-quiet app-fold', type: 'button', 'aria-expanded': String(on), 'aria-label': `${on ? 'Fold' : 'Unfold'} ${label}`,
      onclick: () => { if (on) nav.open.delete(key); else nav.open.add(key); navSave(); renderNav(); if (!on) navLoad(); },
    }, on ? '▾' : '▸');
  };
  const item = (label, cls, current, status, onclick, name, ico) => h('button', {
    class: `ui-btn ui-btn-quiet app-navitem ${cls}` + (current ? ' here' : ''), type: 'button', 'aria-current': current ? 'page' : null, 'aria-label': name || null,
    'data-status': status || null, onclick,
  }, ico ? icon(ico) : null, status ? h('span', { class: 'app-dot', 'aria-hidden': 'true' }) : null, h('span', { class: 'lbl' }, label));
  const projects = app.projects.map((p) => {
    const s = app.summaries.get(p.path) || {};
    const pst = NAV_STATE[s.state] || 'waiting';
    const open = nav.open.has(p.path);
    const chats = (nav.chats.get(p.path) || []).slice().sort((a, b) => b.last_used - a.last_used);
    const rows = open ? [
      // New chat and every chat of the project share one indent (the gap where a chat's fold
      // button goes); a chat's topics sit one step further in.
      h('div', { class: 'app-navrow' }, h('span', { class: 'app-fold-gap' }),
        item('New chat', 'app-navnew', false, null, () => { navShow(false); setProject(p.path); show('chat'); newChat(); }, null, 'plus')),
      ...chats.map((c) => {
        const key = `${p.path}\n${c.id}`;
        const cur0 = p.path === chat.path && c.id === here;
        const many = (c.threads || []).length > 1 || (cur0 && topicCount() > 1);
        const copen = many && nav.open.has(key);
        const cur = p.path === chat.path && (c.id === here || (c.session && c.session === chat.id));
        const st = c.state === 'running' ? 'running' : c.state === 'held' || (cur && chat.limit != null) ? 'usage' : 'waiting';
        return h('div', { class: 'app-navgroup' },
          h('div', { class: 'app-navrow' }, many ? fold(key, c.title) : h('span', { class: 'app-fold-gap' }),
            item(c.title, 'app-navchat', cur && app.tab === 'chat', st, () => navChat(p.path, c))),
          copen ? h('div', { class: 'app-navkids app-navtopics' },
            (cur && topicCount() > (c.threads || []).length ? chat.topics.choices.filter((x) => x.key !== 'auto').map((x) => ({ label: x.label })) : (c.threads || [])).map((t) => item(t.label, 'app-navtopic', cur && chat.topics.current === t.label, null, () => navChat(p.path, c, t.label))),
            item('New topic', 'app-navnew', false, null, async () => { await navChat(p.path, c); topicSheet(); }, `New topic in ${c.title}`, 'plus')) : null);
      })] : [];
    return h('div', { class: 'app-navgroup' },
      h('div', { class: 'app-navrow' }, fold(p.path, p.name),
        projectPress(item(p.name, 'app-navproject', p.path === app.project && app.tab !== 'home' && app.tab !== 'settings', pst,
          () => { navShow(false); setProject(p.path); show('chat'); }), p)),
      open ? h('div', { class: 'app-navkids' }, rows) : null);
  });
  setKids(el, 
    item('Home', 'app-navtop', app.tab === 'home', null, () => { navShow(false); show('home'); }, null, 'home'),
    item('Add a project', 'app-navtop app-navadd', false, null, () => { navShow(false); addProjectSheet(); }, null, 'plus'),
    h('div', { class: 'app-navtree' }, projects),
    item('Settings', 'app-navtop app-navsettings', app.tab === 'settings', null, () => { navShow(false); show('settings'); }, null, 'settings'));
}
// Open a chat of a project, and a topic of it when one is named.
async function navChat(path, c, topic) {
  navShow(false);
  if (app.project !== path) setProject(path);
  if (app.tab !== 'chat') show('chat'); else await openChat();
  if (!(chat.topics && chat.topics.chat === c.id) && !(c.session && c.session === chat.id)) switchChat(c);
  chat.wantTopic = topic || null;
  pickWanted();
}
// A topic chosen in the menu: picked as soon as the chat says which topics it has.
function pickWanted() {
  const t = chat.topics;
  if (!chat.wantTopic || !t || !t.choices) return;
  const want = chat.wantTopic;
  chat.wantTopic = null;
  if (t.current === want) return;
  const c = t.choices.find((x) => x.label === want && x.key !== 'auto');
  chat.pickedTopic = true;
  if (c) send(`/topic:pick ${c.key}`, true);
}
// Where you are, as plain words: a title (the chat's name, or the screen) over a small subtitle
// (the project, and the topic only when the chat has several or one was picked). A tap opens the menu.
function topicCount() {
  const t = chat.topics;
  return t && t.choices ? t.choices.filter((c) => c.key !== 'auto').length : 0;
}
function crumbs() {
  const el = $('#crumbs');
  if (!el) return;
  let title = 'Home'; let sub = '';
  // Settings without a project: this computer's own (theme, Remote access).
  if (app.tab === 'settings' && !app.project) title = 'Settings';
  if (app.tab !== 'home' && app.project) {
    sub = projectName(app.project);
    if (app.tab === 'settings') title = 'Settings';
    else if (app.tab === 'runs') title = 'Runs';
    else if (app.tab === 'plan') { title = app.planTitle || 'Plan'; if (app.planTitle) sub = `Plan · ${sub}`; }
    else if (app.tab === 'board') title = 'Board';
    else if (app.tab === 'files') title = 'Files';
    else {
      title = chatTitle();
      if (chat.topics && chat.topics.current && (topicCount() > 1 || chat.pickedTopic)) sub += ` · ${chat.topics.current}`;
    }
  }
  setKids(el, h('span', { class: 'app-crumb' }, title), sub ? h('span', { class: 'app-crumb-sub' }, sub) : null);
  el.setAttribute('aria-label', `${title}${sub ? `, ${sub}` : ''}. Open the menu`);
  const noApp = isChatProject(app.project);
  const why = appOff(app.project);
  for (const el of document.querySelectorAll('[data-tab]')) {
    if (!APP_ONLY.includes(el.dataset.tab)) continue;
    el.hidden = noApp;
    if (why) { el.setAttribute('aria-disabled', 'true'); el.title = why; } else { el.removeAttribute('aria-disabled'); el.removeAttribute('title'); }
  }
  setupBanner();
  const more = $('#chat-more');
  if (more) more.hidden = !(app.tab === 'chat' && app.project);
  const panel = $('#side-open');
  if (panel) panel.hidden = !sideAvailable();
  if (!sideAvailable() && $('#side') && !$('#side').hidden) sideShow(false);
}
// What can be done with this chat: new chat, topics, delete.
function chatActions() {
  const t = chat.topics;
  const row = (label, f) => h('button', { class: 'ui-menu-item app-choice', type: 'button', onclick: () => { $('#chat-actions').close(); f(); } }, h('span', {}, label));
  const here = (nav.chats.get(chat.path) || []).find((c) => t && c.id === t.chat);
  sheet('chat-actions', chatTitle(), h('div', { class: 'ui-menu', role: 'menu' },
    row('New chat', newChat),
    row('Topics', topicSheet),
    isChatProject(chat.path) ? row('Start an app here', () => startApp(chat.path)) : null,
    t ? row('Hand off', () => send('/chat:handoff', true)) : null,
    here && !here.unsaved ? row('Delete this chat', () => deleteChat(chat.path, here)) : null));
}
// Edge swipes: in from the left edge opens the menu, in from the right edge opens this chat's
// panel (only on the chat screen); a swipe back the way it came closes the one that is open.
// Only one panel is open at a time, and a swipe that starts inside the screen opens nothing, so
// scrolling and the phone's own back swipe are left alone.
const EDGE = 24;
(function swipe() {
  let x0 = null; let y0 = 0; let fromLeft = false; let fromRight = false;
  addEventListener('touchstart', (e) => {
    const t = e.touches[0];
    x0 = t.clientX; y0 = t.clientY;
    const none = $('#nav').hidden && $('#side').hidden;
    fromLeft = none && x0 < EDGE;
    fromRight = none && x0 > innerWidth - EDGE && sideAvailable();
  }, { passive: true });
  addEventListener('touchend', (e) => {
    if (x0 === null) return;
    const t = e.changedTouches[0];
    const dx = t.clientX - x0; const dy = Math.abs(t.clientY - y0);
    if (dy < 60) {
      if (fromLeft && dx > 60) navShow(true);
      else if (fromRight && dx < -60) sideShow(true);
      else if (!$('#nav').hidden && dx < -60) navShow(false);
      else if (!$('#side').hidden && dx > 60) sideShow(false);
    }
    x0 = null;
  }, { passive: true });
})();

// ------------------------------------------------------------------ the chat panel (right)
// What this chat is working with, in folding groups that remember open or closed: its model,
// context, cost, topic and @ references; the files it changed; the files shared in it. It
// mirrors the menu panel on the right: the panel button in the top bar, or a swipe in from the
// right edge; a tap outside, Escape or a swipe back closes it.
const side = { open: new Set(JSON.parse(localStorage.getItem('prism.side') || '["context","changed","shared"]')), info: null, git: null, ask: 0, timer: 0 };
const SIDE_EVENTS = new Set(['user', 'tool_use', 'done', 'interrupted', 'topics', 'usage', 'init', 'checkpoint', 'undone', 'mode']);
const sideAvailable = () => app.tab === 'chat' && !!app.project;
// A path as the project knows it (project-relative), or null for one outside the project.
function relPath(p) {
  if (!p || typeof p !== 'string') return null;
  let r = p.replace(/\\/g, '/');
  const root = (chat.path || '').replace(/\\/g, '/').replace(/\/$/, '');
  if (root && r.startsWith(root + '/')) r = r.slice(root.length + 1);
  else if (r.startsWith('/') || /^[A-Za-z]:\//.test(r)) return null;
  r = r.replace(/^(\.\/)+/, '');
  return r && !r.split('/').includes('..') ? r : null;
}
// The file an edit or write tool call changes (Claude Code's and pi's names), project-relative.
function changedPath(name, input) {
  if (!/^(edit|multiedit|write|notebookedit)$/i.test(name || '') || !input || typeof input !== 'object') return null;
  return relPath(input.file_path || input.notebook_path || input.path);
}
function sideShow(on) {
  if (on && !sideAvailable()) return;
  if (on) navShow(false);
  $('#side').hidden = !on;
  $('#side-scrim').hidden = !on;
  $('#side-open').setAttribute('aria-expanded', String(on));
  if (on) {
    renderSide();
    sideLoad();
    const f = $('#side button');
    if (f) f.focus({ preventScroll: true });
  }
}
async function sideLoad() {
  const path = chat.path;
  const id = chat.topics && chat.topics.chat;
  const ask = ++side.ask;
  if (!path || !rpc.up) return;
  const [info, git] = await Promise.all([
    id ? rpc.call('chat.info', { path, chat: id }).catch(() => null) : null,
    rpc.call('git.status', { path }).catch(() => null)]);
  if (ask !== side.ask || path !== chat.path) return;
  side.info = info; side.git = git;
  if (!$('#side').hidden) renderSide();
}
// Drawn again as the chat goes on; the saved lists are read again a moment after.
function sideRefresh() {
  if ($('#side').hidden) return;
  renderSide();
  clearTimeout(side.timer);
  side.timer = setTimeout(sideLoad, 800);
}
const thousands = (n) => (n >= 1000 ? `${Math.round(n / 1000)}k` : String(n));
function sideOpen(kind, rel) {
  sideShow(false);
  files.seg = kind === 'diff' ? 'changes' : 'files';
  show('files');
  if (kind === 'diff') openDiff(rel, rel.split('/').pop()); else openFile(rel);
}
function sideFileRow(rel, label, kind, extra) {
  const cut = rel.lastIndexOf('/');
  return h('button', { class: 'app-frow app-sidefile', type: 'button', 'aria-label': `${label}: ${rel}`, onclick: () => sideOpen(kind, rel) },
    extra && extra.mark ? h('span', { class: 'app-fmark ' + extra.mark[0], 'aria-hidden': 'true' }, extra.mark[1]) : h('span', { class: 'app-fileicon', 'aria-hidden': 'true', 'data-icon': fileIcon(rel) }, icon(fileIcon(rel))),
    h('span', { class: 'app-sidename' }, h('span', { class: 'app-fname' }, rel.slice(cut + 1)), cut > 0 ? h('span', { class: 'app-sidedir' }, rel.slice(0, cut)) : null),
    extra && extra.counts ? h('span', { class: 'app-counts ui-num' }, h('span', { class: 'add' }, `+${extra.counts[0]}`), h('span', { class: 'del' }, `−${extra.counts[1]}`)) : null,
    extra && extra.note ? h('span', { class: 'app-sidenote' }, extra.note) : null);
}
// Code turns of this chat that can be undone, newest first.
function undoRows() {
  const live = [...chat.checkpoints.values()].filter((c) => !c.undone).reverse();
  if (!live.length) return [];
  return [h('div', { class: 'app-sidesub' }, 'Code turns'), ...live.map((c) => h('div', { class: 'app-undorow' },
    h('span', { class: 'app-sidename' }, `Turn ${c.id}`, c.files.length ? h('span', { class: 'app-sidedir' }, c.files.join(', ')) : null),
    undoBtn(c, 'Undo this turn')))];
}
function renderSide() {
  const el = $('#side');
  const group = (id, title, count, body) => {
    const on = side.open.has(id);
    return h('section', { class: 'app-sidegroup', 'data-group': id, 'aria-label': title },
      h('button', {
        class: 'ui-btn ui-btn-quiet app-sidehead', type: 'button', 'aria-expanded': String(on), 'aria-controls': `side-${id}`,
        onclick: () => { if (on) side.open.delete(id); else side.open.add(id); localStorage.setItem('prism.side', JSON.stringify([...side.open])); renderSide(); },
      }, h('span', { class: 'app-sidefold', 'aria-hidden': 'true' }, on ? '▾' : '▸'), h('span', { class: 'lbl' }, title),
      count !== null ? h('span', { class: 'app-sidecount ui-num' }, String(count)) : null),
      on ? h('div', { class: 'app-sidebody', id: `side-${id}` }, body) : null);
  };
  const empty = (text) => h('p', { class: 'app-sideempty' }, text);
  const kv = (k, v, extra) => h('div', { class: 'app-kv' }, h('span', { class: 'k' }, k), h('span', { class: 'v' }, v), extra || null);
  // Context: model and effort, what the window holds, the cost, the topic and its @ references.
  const pct = chat.tokens !== null ? Math.min(100, Math.round(chat.tokens * 100 / windowNow())) : null;
  const t = chat.topics;
  const n = topicCount();
  const refs = [...((side.info && side.info.refs) || []).map((r) => ({ label: r.label, chat: r.chat })),
    ...(chat.refs || []).map((r) => ({ label: r.label, chat: 'With your next message' }))];
  const context = [
    kv('Model', models.choices ? chipText() : 'Loading…'),
    chat.lastModel ? kv('Last answer', modelName(chat.path, chat.lastModel)) : null,
    kv('Context', pct !== null ? `${thousands(chat.tokens)} of ${thousands(windowNow())} (${pct}%)` : 'Nothing used yet',
      pct !== null ? h('div', { class: 'app-meter', role: 'meter', 'aria-label': 'Context used', 'aria-valuemin': '0', 'aria-valuemax': '100', 'aria-valuenow': String(pct) }, h('span', { style: `width:${pct}%` })) : null),
    kv('Cost', `${usd(chat.cost)} this session`),
    kv('Topic', t && t.current ? (n > 1 ? `${t.current} (one of ${n})` : t.current) : 'Not named yet'),
    h('div', { class: 'app-kv refs' }, h('span', { class: 'k' }, 'References'),
      refs.length ? h('div', { class: 'app-sidechips' }, refs.map((r) => h('span', { class: 'app-ref', title: r.chat }, `@${r.label}`, h('span', { class: 'app-refchat' }, ` · ${r.chat}`))))
        : h('span', { class: 'v quiet' }, 'None yet. Type @ in the message box to point to a topic.'))];
  // Files changed during this chat: from its saved topics and from this session's tool calls.
  const changed = [...new Set([...((side.info && side.info.changed) || []), ...chat.changed])];
  const g = side.git;
  const markOf = (f) => (!g ? null : g.new.includes(f) ? ['new', '+'] : g.deleted.includes(f) ? ['deleted', '−'] : g.changed.includes(f) ? ['changed', 'M'] : null);
  const changedRows = changed.map((f) => {
    const mark = markOf(f);
    const counts = g && g.counts && g.counts[f];
    return sideFileRow(f, 'Changed', 'diff', { mark, counts: mark && counts ? counts : null, note: g && !mark ? 'Committed or undone' : null });
  });
  const shared = [...new Set([...((side.info && side.info.shared) || []), ...chat.shared])];
  const sharedRows = shared.map((f) => sideFileRow(f, 'Shared', 'file', null));
  setKids(el, 
    h('div', { class: 'app-sidetop' }, h('strong', {}, 'This chat'),
      h('button', { class: 'ui-btn ui-btn-quiet app-round', type: 'button', 'aria-label': 'Close the chat panel', onclick: () => sideShow(false) }, '×')),
    h('div', { class: 'app-sidescroll' },
      group('context', 'Context', null, context),
      group('changed', 'Files changed in this chat', changed.length, [
        ...(changedRows.length ? changedRows : [empty("Claude hasn't changed any files in this chat yet.")]),
        ...undoRows()]),
      group('shared', 'Files shared', shared.length, sharedRows.length ? sharedRows : empty('No files shared in this chat yet. Use + in the message box to attach one.'))));
}

// ------------------------------------------------------------------ home (dashboard)
const STATE = {
  needs_you: { word: 'Needs you', icon: 'person', status: 'needsYou', rank: 0 },
  failed: { word: 'Failed', icon: 'error', status: 'error', rank: 1 },
  running: { word: 'Running', icon: 'running', status: 'running', rank: 2 },
  held: { word: 'Held by a usage limit', icon: 'idle', status: 'usage', rank: 3 },
  idle: { word: 'Idle', icon: 'idle', status: 'waiting', rank: 4 },
  unknown: { word: 'Unknown', icon: 'info', status: 'waiting', rank: 5 },
  missing: { word: 'Folder not found', icon: 'warning', status: 'waiting', rank: 6 },
};
const REASON = {
  sign_in: ['Signed out', 'lock'], connection_lost: ['Connection lost', 'link'], choose: ['Run stopped', 'person'],
};
const FILTERS = [
  ['all', 'All'], ['needs_you', 'Needs you'], ['failed', 'Failed'], ['running', 'Running'], ['held', 'Held'], ['idle', 'Idle'], ['missing', 'Not found'],
];

async function loadProjects() {
  try {
    const r = await (await fetch('/api/projects', { cache: 'no-store' })).json();
    app.projects = r.projects || [];
    app.root = r.root;
    app.home = r.home || '';
    app.window = r.context_window || app.window;
  } catch (e) {
    return;
  }
  crumbs();
  await Promise.all(app.projects.map(async (p) => {
    if (p.missing) {
      app.summaries.set(p.path, { name: p.name, path: p.path, state: 'missing', cost_today_usd: 0 });
      return;
    }
    try {
      app.summaries.set(p.path, await rpc.call('status', { path: p.path }));
    } catch (e) {
      if (!e.link) app.summaries.set(p.path, { name: p.name, path: p.path, state: 'unknown', detail: e.message, cost_today_usd: 0 });
    }
  }));
  app.loaded = true;
  if (APP_ONLY.includes(app.tab) && (isChatProject(app.project) || appOff(app.project))) show('chat');
  crumbs();
  if (app.tab === 'chat') updateSend();
  if (app.tab === 'home') renderHome();
  if (!$('#nav').hidden) renderNav();
}

function activity(s) {
  if (s.state === 'needs_you' && s.needs_you_reason === 'sign_in') return 'Claude needs you to sign in';
  if (s.detail && ['unknown', 'needs_you', 'running', 'held'].includes(s.state)) return s.detail.replace(/`/g, '');
  if (s.state === 'running') return 'Claude is working';
  if (s.state === 'idle') return 'Nothing running';
  return '';
}

function when(s) {
  if (s.last_activity) return ago(Date.parse(s.last_activity));
  return s.last_opened > 0 ? `opened ${ago(s.last_opened * 1000)}` : 'not opened yet';
}

// Two listed projects with one name are told apart by their folder, shortened with ~ for home.
function folderWords(path) {
  const home = app.home || '';
  return home && (path === home || path.startsWith(home + '/')) ? '~' + path.slice(home.length) : path;
}
function sameName(s) { return app.projects.filter((p) => p.name === s.name).length > 1; }
function card(s) {
  const dup = sameName(s);
  const st = STATE[s.state] || STATE.unknown;
  const reason = s.state === 'needs_you' && REASON[s.needs_you_reason];
  const word = s.setup === false || (s.state === 'unknown' && (s.detail || '').includes('not set up')) ? 'Not set up' : st.word;
  const text = activity(s);
  return h('button', {
    class: 'ui-card app-card', type: 'button', 'data-status': st.status, 'data-state': s.state,
    'aria-label': `Open project ${s.name}${dup ? ` (${folderWords(s.path)})` : ''}, ${word}${text ? ', ' + text : ''}`,
    onclick: () => { setProject(s.path); show('chat'); },
  },
  h('div', { class: 'app-card-top' },
    h('span', { class: 'app-card-name' }, s.name),
    reason ? h('span', { class: 'app-badge' }, icon(reason[1]), reason[0]) : null),
  h('div', { class: 'app-where' }, dup ? folderWords(s.path) : 'On this computer'),
  h('div', { class: 'app-state' }, icon(st.icon), word),
  text ? h('div', { class: 'app-card-activity' }, text) : null,
  s.context_pct !== null && s.context_pct !== undefined
    ? h('div', { class: 'app-context' }, `Context ${s.context_pct}%`,
      h('div', { class: 'ui-progress' }, h('span', { style: `width:${s.context_pct}%` })))
    : null,
  h('div', { class: 'app-foot ui-num' }, `${usd(s.cost_today_usd)} today · ${when(s)}`));
}

function renderHome() {
  const view = $('#view-home');
  const all = app.projects.map((p) => app.summaries.get(p.path)).filter(Boolean);
  all.sort((a, b) => (STATE[a.state] || STATE.unknown).rank - (STATE[b.state] || STATE.unknown).rank
    || (b.last_activity || '').localeCompare(a.last_activity || '') || a.name.localeCompare(b.name));
  const count = (f) => (f === 'all' ? all.length : all.filter((s) => s.state === f).length);
  const q = app.search.trim().toLowerCase();
  const shown = all.filter((s) => (app.filter === 'all' || s.state === app.filter) && (!q || s.name.toLowerCase().includes(q)));
  const chips = FILTERS.filter(([f]) => (f !== 'missing' && f !== 'held') || count(f) > 0 || app.filter === f).map(([f, label]) =>
    h('button', {
      class: 'ui-btn app-chip', type: 'button', 'aria-pressed': String(app.filter === f),
      onclick: () => { app.filter = f; renderHome(); },
    }, label, h('span', { class: 'n ui-num' }, String(count(f)))));
  const search = h('input', {
    class: 'ui-input app-search', type: 'search', placeholder: 'Search projects', 'aria-label': 'Search projects', value: app.search,
    oninput: (e) => { app.search = e.target.value; renderHome(); $('.app-search').focus(); },
  });
  let body;
  if (!app.loaded) body = h('div', { class: 'app-cards' }, h('div', { class: 'ui-skeleton' }), h('div', { class: 'ui-skeleton' }));
  else if (!all.length) {
    body = h('div', { class: 'ui-state' }, h('div', { class: 'ui-state-icon' }, icon('home')),
      h('h3', {}, 'No projects here yet'),
      h('p', {}, chatWords.empty),
      app.root ? h('details', { class: 'app-project-root' }, h('summary', {}, chatWords.where), h('code', {}, app.root)) : null,
      h('button', { class: 'ui-btn ui-btn-primary', type: 'button', onclick: addProjectSheet }, 'Add a project'));
  } else if (!shown.length) body = h('p', { class: 'app-empty' }, 'No projects match. Change the search or the filter.');
  else {
    body = h('div', { class: 'app-cards' }, shown.map((s) => h('div', { class: 'app-cardwrap' }, card(s),
      h('button', { class: 'ui-btn ui-btn-quiet app-round app-cardmore', type: 'button', 'aria-label': `Project actions ${s.name}${sameName(s) ? ` (${folderWords(s.path)})` : ''}`, onclick: () => projectSheet(s) }, icon('more')))));
  }
  const focused = document.activeElement && document.activeElement.classList.contains('app-search');
  const pos = focused ? document.activeElement.selectionStart : null;
  const add = h('button', { class: 'ui-btn app-addproject', type: 'button', onclick: addProjectSheet }, icon('plus'), 'Add a project');
  setKids(view, h('div', { class: 'app-tools' }, h('div', { class: 'app-toolrow' }, all.length > 1 ? search : null, all.length ? add : null),
    h('div', { class: 'app-chips', role: 'group', 'aria-label': 'Filter' }, chips)), body);
  if (focused) { const s = $('.app-search'); s.focus(); s.setSelectionRange(pos, pos); }
}

// ------------------------------------------------------------------ markdown
// A small, safe renderer for the answers: every piece of text becomes a text node, no HTML from
// the model is ever parsed. Headings, bold, italic, strike, inline and fenced code (with Copy),
// links (http, https and mailto only, in a new tab), lists, tables, block quotes and rules.
const SAFE_URL = /^(https?:|mailto:)/i;
function copyText(text) {
  const done = () => toast('Copied');
  if (navigator.clipboard && window.isSecureContext) {
    navigator.clipboard.writeText(text).then(done, () => copyFallback(text, done));
  } else copyFallback(text, done);
}
function copyFallback(text, done) {
  const ta = h('textarea', { 'aria-hidden': 'true', style: 'position:fixed;left:-9999px;top:0' });
  ta.value = text;
  document.body.append(ta);
  ta.select();
  let ok = false;
  try { ok = document.execCommand('copy'); } catch (e) { ok = false; }
  ta.remove();
  if (ok) done(); else toast("Couldn't copy. Select the text and copy it yourself.");
}
const INLINE = [
  ['code', /`([^`\n]+)`/],
  ['link', /\[([^\]\n]+)\]\(([^)\s]+)(?:\s+"[^"]*")?\)/],
  ['auto', /\bhttps?:\/\/[^\s<>()]+[^\s<>().,;:!?'"]/],
  ['strong', /\*\*(?=\S)([\s\S]*?\S)\*\*|__(?=\S)([\s\S]*?\S)__/],
  ['strike', /~~(?=\S)([\s\S]*?\S)~~/],
  ['em', /\*(?=[^\s*])([^*\n]*?[^\s*])\*|(?<![\w])_(?=[^\s_])([^_\n]*?[^\s_])_(?![\w])/],
];
function inline(text) {
  const out = [];
  let rest = text;
  while (rest) {
    let best = null;
    for (const [kind, re] of INLINE) {
      const m = re.exec(rest);
      if (m && (!best || m.index < best.m.index)) best = { kind, m };
    }
    if (!best) { out.push(document.createTextNode(rest)); break; }
    const { kind, m } = best;
    if (m.index) out.push(document.createTextNode(rest.slice(0, m.index)));
    if (kind === 'code') out.push(h('code', {}, m[1]));
    else if (kind === 'link' || kind === 'auto') {
      const href = kind === 'link' ? m[2] : m[0];
      const label = kind === 'link' ? inline(m[1]) : [m[0]];
      // Web pages and the project's files (a path inside the project) open in the viewer
      // (viewer.js); mail links as is; anything else is plain text.
      const web = /^https?:/i.test(href);
      const file = web || SAFE_URL.test(href) ? null : fileLinkTarget(href);
      if (SAFE_URL.test(href) || file) {
        out.push(h('a', { href: file ? '#' : href, target: file ? null : '_blank', rel: 'noopener noreferrer', 'data-view': web ? href.replace(/#.*$/, '') : file }, label));
      } else out.push(h('span', {}, label));
    } else {
      const inner = m[1] !== undefined ? m[1] : m[2];
      out.push(h(kind === 'strong' ? 'strong' : kind === 'strike' ? 's' : 'em', {}, inline(inner)));
    }
    rest = rest.slice(m.index + m[0].length);
  }
  return out;
}
function para(lines) {
  const kids = [];
  lines.forEach((l, i) => { if (i) kids.push(h('br')); kids.push(...inline(l.trim())); });
  return h('p', {}, kids);
}
function codeBlock(code, lang) {
  return h('div', { class: 'md-code' },
    h('div', { class: 'md-code-head' }, h('span', {}, lang || 'Code'),
      h('button', { class: 'ui-btn ui-btn-quiet md-copy', type: 'button', 'aria-label': `Copy ${lang || 'code'}`, onclick: () => copyText(code) }, 'Copy')),
    h('pre', {}, h('code', { html: colour(code, langOf(lang, true)) })));
}
const cells = (line) => line.trim().replace(/^\|/, '').replace(/\|$/, '').split('|').map((c) => c.trim());
const isRule = (l) => /^\s{0,3}([-*_])(\s*\1){2,}\s*$/.test(l);
const LIST = /^(\s*)([-*+]|\d{1,9}[.)])\s+(.*)$/;
function mdBlocks(lines) {
  const out = [];
  let i = 0;
  while (i < lines.length) {
    const line = lines[i];
    if (!line.trim()) { i++; continue; }
    const fence = line.match(/^\s*(```+|~~~+)\s*([\w+#.-]*)/);
    if (fence) {
      const body = [];
      i++;
      while (i < lines.length && !lines[i].trim().startsWith(fence[1])) body.push(lines[i++]);
      i++;
      out.push(codeBlock(body.join('\n'), fence[2]));
      continue;
    }
    const head = line.match(/^\s{0,3}(#{1,6})\s+(.*?)\s*#*\s*$/);
    if (head) { out.push(h(`h${Math.min(6, head[1].length + 2)}`, { class: 'md-h' }, inline(head[2]))); i++; continue; }
    if (isRule(line)) { out.push(h('hr')); i++; continue; }
    if (/^\s{0,3}>/.test(line)) {
      const q = [];
      while (i < lines.length && /^\s{0,3}>/.test(lines[i])) q.push(lines[i++].replace(/^\s{0,3}>\s?/, ''));
      out.push(h('blockquote', {}, mdBlocks(q)));
      continue;
    }
    if (line.includes('|') && i + 1 < lines.length && /^\s*\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)*\|?\s*$/.test(lines[i + 1])) {
      const head2 = cells(line);
      const align = cells(lines[i + 1]).map((c) => (c.startsWith(':') && c.endsWith(':') ? 'center' : c.endsWith(':') ? 'right' : null));
      i += 2;
      const rows = [];
      while (i < lines.length && lines[i].includes('|') && lines[i].trim()) rows.push(cells(lines[i++]));
      const td = (tag, c, n) => h(tag, { style: align[n] ? `text-align:${align[n]}` : null }, inline(c));
      out.push(h('div', { class: 'md-table' }, h('table', {},
        h('thead', {}, h('tr', {}, head2.map((c, n) => td('th', c, n)))),
        h('tbody', {}, rows.map((r) => h('tr', {}, head2.map((_, n) => td('td', r[n] || '', n))))))));
      continue;
    }
    const li = line.match(LIST);
    if (li) {
      const ordered = /\d/.test(li[2]);
      const base = li[1].length;
      const list = h(ordered ? 'ol' : 'ul', { start: ordered && parseInt(li[2], 10) !== 1 ? String(parseInt(li[2], 10)) : null });
      while (i < lines.length) {
        const m = lines[i].match(LIST);
        if (!m || m[1].length !== base || /\d/.test(m[2]) !== ordered) break;
        const body = [m[3]];
        i++;
        // The item goes on while lines are indented deeper than its marker (or are blank between).
        while (i < lines.length) {
          const l = lines[i];
          const ind = l.match(/^\s*/)[0].length;
          if (l.trim() && ind > base) { body.push(l.slice(Math.min(ind, base + 2))); i++; continue; }
          if (!l.trim() && i + 1 < lines.length && lines[i + 1].trim() && lines[i + 1].match(/^\s*/)[0].length > base) { body.push(''); i++; continue; }
          break;
        }
        const kids = mdBlocks(body);
        // A one-paragraph item is its text, not a paragraph.
        if (kids.length && kids[0].tagName === 'P') kids.splice(0, 1, ...kids[0].childNodes);
        list.append(h('li', {}, kids));
      }
      out.push(list);
      continue;
    }
    const p = [];
    while (i < lines.length && lines[i].trim() && !LIST.test(lines[i]) && !/^\s*(```|~~~)/.test(lines[i])
      && !/^\s{0,3}(#{1,6}\s|>)/.test(lines[i]) && !(p.length && isRule(lines[i]))) p.push(lines[i++]);
    if (!p.length) p.push(lines[i++]);
    out.push(para(p));
  }
  return out;
}
function markdown(text) {
  return mdBlocks(String(text || '').replace(/\r\n?/g, '\n').split('\n'));
}
// The reply's last line `SIGNAL: rule …` proposes a rule: the card shows it, the answer does not.
function stripRule(t) {
  const lines = String(t || '').split('\n');
  let i = lines.length - 1;
  while (i >= 0 && !lines[i].trim()) i--;
  if (i < 0 || !/^SIGNAL: rule \S/.test(lines[i].replace(/[*`]/g, '').trim())) return t;
  return lines.slice(0, i).join('\n').replace(/\s+$/, '');
}
function answer(text, partial) {
  text = stripRule(text);
  const el = h('div', { class: 'app-msg assistant md' + (partial ? ' partial' : '') }, markdown(text));
  if (!partial) {
    el.dataset.text = text;
    el.append(h('div', { class: 'app-actions app-foot' }, h('button', { class: 'ui-btn ui-btn-quiet app-act', type: 'button', 'aria-label': 'Copy answer',
      onclick: () => { copyText(text); toast('Copied'); } }, icon('copy')),
    h('button', { class: 'ui-btn ui-btn-quiet app-act', type: 'button', 'aria-label': 'More actions', onclick: () => msgMenu(el) }, icon('more'))));
  }
  return el;
}
// A sent file in a message: a picture as its thumbnail, anything else as a chip with its name.
const PICTURE = /\.(png|jpe?g|gif|webp)$/i;
// A file's icon (a picture or a page; the folder icon is for folders and the Files tab).
function fileIcon(name) {
  if (PICTURE.test(name) || /\.(svg|bmp|avif|heic)$/i.test(name)) return 'image';
  if (/\.(xlsx|csv)$/i.test(name)) return 'table';
  if (/\.pptx$/i.test(name)) return 'slides';
  if (/\.docx$/i.test(name)) return 'document';
  return 'file';
}
function sentFile(path) {
  const name = path.split('/').pop();
  const pic = PICTURE.test(path);
  const project = chat.path;
  return h('button', { class: 'app-chip app-chip-open', type: 'button', title: name, 'aria-label': `Open ${name}`, onclick: () => openViewer({ path: project, file: path }) },
    pic ? h('img', { class: 'app-thumb', alt: '', src: `/api/file?path=${encodeURIComponent(project)}&file=${encodeURIComponent(path)}` })
      : h('span', { class: 'app-fileicon', 'aria-hidden': 'true' }, icon(fileIcon(name))),
    h('span', { class: 'app-chipname' }, name));
}
// The person's answer to a question the session asked (Auto wants another model).
async function choose(ask, key) {
  const a = chat.asks.get(ask);
  if (a) for (const b of a.el.querySelectorAll('button')) b.disabled = true;
  try {
    await rpc.call('session.control', { path: chat.path, id: chat.id, cmd: 'choose', ask, key });
  } catch (e) {
    if (a) for (const b of a.el.querySelectorAll('button')) b.disabled = false;
    failed(e);
  }
}

// ---- the actions of a message: a long press (touch) or a right-click (mouse) on any message,
// or its "…" button, opens one menu. Your messages: Copy, Edit, Resend, Branch from here and the
// chat's Summarize and fork, Summarize and clear, Hand off; answers: Copy, Branch from here and
// those three. Each is also a slash command (/msg:edit, /msg:resend, /msg:branch, /chat:...).
function msgOf(el) {
  const m = el && el.closest && el.closest('#transcript .app-msg');
  return m && !m.classList.contains('partial') && !m.classList.contains('command') ? m : null;
}
// Where a message sits in its topic when no Turn event said so (a record from before they were
// sent): counted from the nearest placed message before it, or from the start. Only with one topic.
function placeOf(el) {
  if (el.dataset.turn !== undefined) return { n: Number(el.dataset.turn), topic: el.dataset.topic };
  if (topicCount() > 1) return null;
  const mineList = [...document.querySelectorAll('#transcript .app-msg.user:not(.command)')];
  const user = el.classList.contains('user') ? el : [...mineList].reverse().find((x) => x.compareDocumentPosition(el) & Node.DOCUMENT_POSITION_FOLLOWING);
  if (!user) return null;
  const at = mineList.indexOf(user);
  if (at < 0) return null;
  let base = -1, from = -1, topic = null;
  for (let i = at; i >= 0; i--) if (mineList[i].dataset.turn !== undefined) { base = Number(mineList[i].dataset.turn); from = i; topic = mineList[i].dataset.topic || null; break; }
  const n = base + (at - from);
  // The record holds fewer messages than the page shows (a chat an update restarted from a
  // conversation it could not read): such a message has no number there.
  const count = chat.topics && chat.topics.count;
  if (typeof count === 'number' && n >= count) return { missing: true };
  return { n, topic };
}
function msgMenu(el) {
  if (msgMenuOpen()) return;
  const mine = el.classList.contains('user');
  const text = el.dataset.text || el.innerText;
  const picked = selectionIn(el) ? String(window.getSelection()).trim() : '';
  const found = placeOf(el);
  const missing = !!(found && found.missing);
  const place = missing ? null : found;
  const known = !!place;
  if (place && el.dataset.turn === undefined) { el.dataset.turn = place.n; if (place.topic) el.dataset.topic = place.topic; }
  const here = known && chat.topics && chat.topics.choices
    && ((chat.topics.choices.find((c) => c.label === chat.topics.current && c.key !== 'auto') || {}).key !== undefined || topicCount() <= 1);
  const n = known ? place.n + 1 : 0;
  const busy = () => { if (chat.busy) { toast('Wait until the answer is finished.'); return true; } return false; };
  const run = (cmd, follow) => () => { if (busy()) return; if (follow) chat.follow = true; send(cmd, true); };
  const row = (label, about, f, off) => h('button', {
    class: 'ui-menu-item app-choice', type: 'button', role: 'menuitem', disabled: off ? true : null,
    ...(off ? { 'data-why': off } : {}),
    onclick: () => { $('#msg-actions').close(); f(); },
  }, h('span', { class: 'app-choice-main' }, h('span', {}, label), (off || about) ? h('span', { class: 'app-choice-cap' }, off || about) : null));
  // A row that is off says why, in one line: never a button that silently does nothing.
  const noRecord = 'This chat has no topic record yet (an older Prism started it). It updates itself when idle; try again in a moment.';
  const turnWhy = !chat.topics ? noRecord
    : missing ? 'This message is from before this chat kept its messages, so it can\'t be edited, sent again or branched. New messages can.'
    : !known ? 'Open this chat again to use this: its topics make the place of this message unclear'
    : !here ? 'This message is in another topic. Switch to that topic to use this.' : null;
  const chatWhy = chat.topics ? null : noRecord;
  const rows = [
    row('Copy', null, () => copyText(text)),
    row('Select text', 'Pick words of it to copy', () => selectMode(el)),
    row('Keep as a rule', 'Every later chat and run follows it', () => keepRule(picked || text)),
    mine ? row('Edit', 'Change it and run it again from there', () => { if (!busy()) startEdit(el); }, turnWhy) : null,
    mine ? row('Resend', 'Run it again as it is', run(`/msg:resend ${n}`), turnWhy) : null,
    row('Branch from here', 'A new chat with the conversation up to here; this one stays', run(`/msg:branch ${n}`, true), turnWhy),
    row('Summarize and fork', 'A new chat that starts from a note of this one', run('/chat:summarize-fork', true), chatWhy),
    row('Summarize and clear', 'Start fresh here from a note of this chat', run('/chat:summarize-clear'), chatWhy),
    row('Hand off', 'Compact, or hand off to a fresh start', run('/chat:handoff'), chatWhy),
  ];
  sheet('msg-actions', mine ? 'Your message' : 'Answer', h('div', { class: 'ui-menu', role: 'menu', 'aria-label': 'Message actions' }, rows));
}
// Keep a rule: the words are made one line and can be changed before they are kept.
function keepRule(text) {
  const one = text.replace(/\s+/g, ' ').trim().slice(0, 300);
  const input = h('input', { class: 'ui-input', id: 'rule-text', type: 'text', 'aria-label': 'The rule', value: one });
  const d = sheet('rule-keep', 'Keep as a rule', h('div', { class: 'ui-form' },
    h('p', { class: 'ui-secondary' }, 'Claude gets this with every later chat and run in this project. Reword it as a short rule if you like.'), input),
  h('button', { class: 'ui-btn ui-btn-primary', type: 'button', onclick: async () => {
    const rule = input.value.trim();
    if (!rule) return;
    try {
      await rpc.call('settings.add', { path: chat.path, section: 'memory', text: rule });
      d.close(); toast('Kept as a rule');
    } catch (e) { toast("That couldn't be kept as a rule. It must be one line, and all rules must fit in the size that is sent."); }
  } }, 'Keep this rule'));
  input.focus();
}
const msgMenuOpen = () => { const d = $('#msg-actions'); return !!(d && d.open); };
// Select text: this one message takes the phone's own selection (and its Copy menu) until a tap
// lands outside it; its words start selected.
function selectMode(el) {
  for (const x of document.querySelectorAll('.app-msg.selectable')) x.classList.remove('selectable');
  el.classList.add('selectable');
  const sel = window.getSelection && window.getSelection();
  if (sel) { const r = document.createRange(); r.selectNodeContents(el); sel.removeAllRanges(); sel.addRange(r); }
  const out = (e) => {
    if (el.contains(e.target)) return;
    el.classList.remove('selectable');
    removeEventListener('pointerdown', out, true);
  };
  setTimeout(() => addEventListener('pointerdown', out, true), 0);
}
// Long press: half a second without moving (10 px) opens the menu, once per touch; the phone's
// own callout and selection stay out of it (app.css), except in a message put in Select text.
const press = { timer: 0, x: 0, y: 0, fired: false };
function selectionIn(el) {
  const sel = window.getSelection && window.getSelection();
  return !!sel && !sel.isCollapsed && sel.rangeCount > 0 && el.contains(sel.getRangeAt(0).commonAncestorContainer);
}
function pressStart(e) {
  const el = msgOf(e.target);
  clearTimeout(press.timer); press.timer = 0;
  if (!el || e.touches.length !== 1 || e.target.closest('button, a, summary, textarea, input')) return;
  if (el.classList.contains('selectable') || selectionIn(el) || msgMenuOpen()) return;
  press.x = e.touches[0].clientX; press.y = e.touches[0].clientY; press.fired = false;
  press.timer = setTimeout(() => {
    press.timer = 0;
    if (selectionIn(el) || msgMenuOpen()) return;
    press.fired = true;
    const sel = window.getSelection && window.getSelection();
    if (sel) sel.removeAllRanges();
    msgMenu(el);
  }, 500);
}
function pressMove(e) {
  const t = e.touches[0];
  if (e.touches.length !== 1 || (t && Math.hypot(t.clientX - press.x, t.clientY - press.y) > 10)) { clearTimeout(press.timer); press.timer = 0; }
  else if (press.fired && e.cancelable) e.preventDefault();
}
function pressEnd(e) {
  clearTimeout(press.timer); press.timer = 0;
  if (press.fired) { press.fired = false; if (e.cancelable) e.preventDefault(); }
}
function rightClick(e) {
  const el = msgOf(e.target);
  if (!el) return;
  // A right-click on selected text keeps the browser's own menu (Copy).
  if (el.classList.contains('selectable') || selectionIn(el) || e.target.closest('a, textarea, input')) return;
  e.preventDefault();
  // A long press gives a contextmenu too while the finger is down (Android, some iPads): the touch
  // already opened the menu, or will; a menu that is open is not opened again.
  if (press.fired || press.timer || msgMenuOpen()) return;
  msgMenu(el);
}
// Edit: the message's words go in the box with a bar that says which one is edited.
function startEdit(el) {
  const box = $('#message');
  if (!box) return;
  chat.editing = { n: Number(el.dataset.turn), topic: el.dataset.topic };
  box.value = el.dataset.text || el.innerText;
  editBar();
  box.focus();
  box.dispatchEvent(new Event('input'));
}
function stopEdit() {
  chat.editing = null;
  editBar();
}
function editBar() {
  const bar = $('#editbar');
  if (!bar) return;
  bar.hidden = !chat.editing;
  if (chat.editing) {
    setKids(bar, icon('edit'), h('span', { class: 'grow' }, `Editing message ${chat.editing.n + 1}. ${onScreenKeys() ? 'Tap send to run it again from there.' : 'Enter runs it again from there.'}`),
      h('button', { class: 'ui-btn ui-btn-quiet', type: 'button', onclick: () => { stopEdit(); const b = $('#message'); b.value = ''; b.dispatchEvent(new Event('input')); } }, 'Cancel'));
  }
}
// A handoff note the chat's model wrote: change it if you like, then Use this or Cancel.
function handoffCard(e) {
  const where = e.action === 'new' ? 'a new chat' : 'a fresh start in this chat';
  const ta = h('textarea', { class: 'ui-textarea app-notebox', 'aria-label': 'Handoff note', rows: '8' });
  ta.value = e.note;
  const answer = async (key) => {
    for (const x of card.querySelectorAll('button, textarea')) x.disabled = true;
    try {
      if (key === 'use' && e.action === 'new') chat.follow = true;
      await rpc.call('session.control', { path: chat.path, id: chat.id, cmd: 'handoff', ask: e.id, key, note: ta.value });
    } catch (err) {
      for (const x of card.querySelectorAll('button, textarea')) x.disabled = false;
      failed(err);
    }
  };
  const card = h('div', { class: 'ui-card app-need app-ask app-handoff', 'data-status': 'needsYou', role: 'group', 'aria-label': 'Handoff note', 'data-note': e.id },
    h('p', { class: 'app-ask-text' }, `Handoff note for ${where}`, e.model ? h('span', { class: 'app-model-tag' }, `by ${e.model}`) : null),
    ta,
    h('div', { class: 'app-actions' },
      h('button', { class: 'ui-btn ui-btn-primary', type: 'button', 'data-key': 'use', onclick: () => answer('use') }, 'Use this'),
      h('button', { class: 'ui-btn', type: 'button', 'data-key': 'cancel', onclick: () => answer('cancel') }, 'Cancel')));
  return card;
}

// ------------------------------------------------------------------ chat
// The chat of the chosen project: a session on the computer that runs Prism, which keeps the
// chat's topics and runs its slash commands. The running one is attached from the start, so the
// whole conversation shows; a new one starts with the first message.
const chat = {
  path: null, id: null, seq: 0, busy: false, cost: 0, tokens: null, status: null, lastModel: null,
  drafts: [], outbox: [], attach: [], own: new Set(), attached: false, starting: false, progress: null, ended: false, gen: 0,
  tools: new Map(), partial: null, partialText: '', frame: 0, el: null, follow: true, unseen: false, pinned: 0, asks: new Map(), lastAnswer: null,
  // What the next session opens: `auto` (no preference: the project was opened, so a running
  // session of it is attached), `new` (a new chat was asked for: never an existing session), or
  // a saved chat's id; and what the session says.
  want: 'auto', topics: null,
  // Files this chat's tool calls changed and files sent with its messages, as they stream in.
  changed: new Set(), shared: new Set(),
  // The chat's mode (ask, code, plan) as the session says it; a pick made before the session
  // started waits in modeWant.
  mode: 'ask', modeWant: null,
  // The running turn's activity group, the answers it said so far, the last finished group, and
  // the Code turns' checkpoints (id -> { files, undone, group }).
  turn: null, turnTexts: [], lastGroup: null, checkpoints: new Map(),
  // The message the answers that come now belong to ({ topic, n }), the message being edited,
  // and whether this screen asked for the new chat that comes next (Branch, a handoff).
  curTurn: null, editing: null, follow: false, quietDone: false,
  // The whole context window of the chat's model, as the session says it after each answer.
  window: null,
};
const models = { path: null, choices: null, byPath: new Map() };
// A model id of a record as people read it ("Haiku 5.5"), from the picker of that project.
function modelName(path, id, backend) {
  const c = models.byPath.get(path);
  const key = backend || (path === chat.path && pick().model);
  const selected = c?.models.find((x) => x.value === key && x.id === id);
  if (!selected && backend && harnessNames[backend.split(':')[0]] && backend !== 'claude') return routed(id, backend.split(':')[0]);
  const m = selected || c?.models.find((x) => x.value !== 'auto' && ((x.id && x.id === id) || x.value === id));
  // A model of your own reads as the model id it runs ("qwen4-35b-a3b"), so you see what runs.
  if (m) return routed(m.name || m.id || m.label, m.harness);
  // A Claude model the picker does not list (the CLI picked another of a family): its family
  // and version ("Sonnet 4.6").
  const parts = String(id || '').split('-');
  const fam = c?.models.find((x) => x.harness === 'claude' && x.value !== 'auto' && !x.own && parts.slice(1).includes(x.value));
  if (!fam) return id;
  const version = parts.slice(1).filter((p) => /^\d{1,5}$/.test(p)).join('.');
  return routed(version ? `${fam.label} ${version}` : fam.label, 'claude');
}
async function choicesFor(path) {
  if (models.byPath.has(path) || !rpc.up) return;
  try { models.byPath.set(path, await rpc.call('chat.choices', { path })); } catch (e) { /* the ids show */ }
}

function pickKey(path) { return 'prism.chatmodel:' + ((path === undefined ? chat.path : path) || ''); }
function pick(path) {
  // Other viewers can change the saved default while this page has its own choice.
  if (path === undefined && chat.pick) return chat.pick;
  try { return JSON.parse(localStorage.getItem(pickKey(path)) || 'null') || { model: 'auto', effort: null }; } catch (e) { return { model: 'auto', effort: null }; }
}
function setPick(p) {
  const prev = pick();
  chat.el?.querySelector('.app-install')?.remove();
  chat.pick = p;
  localStorage.setItem(pickKey(), JSON.stringify(p));
  chat.modelError = null;
  chip();
  status();
  // A chat with a session (or messages on their way to one) gets the choice in order with its
  // messages: picked before a message, it applies to it; picked after, from the next one. Sent
  // when the link is back if it is down.
  if (chat.id || chat.outbox.length) {
    chat.outbox.push({ cid: newCid(), model: p.model || 'auto', effort: p.effort, prev });
    flush();
  }
}
// The chat's session did not take a model choice: the picker goes back to what the chat runs
// on and says so in red, and so does the conversation.
function modelFailed(m, e) {
  const later = chat.outbox.some((x) => x.model !== undefined);
  if (!later && m.prev) {
    chat.pick = m.prev;
    localStorage.setItem(pickKey(), JSON.stringify(m.prev));
  }
  const why = e.type === 'bad_params' ? 'that choice is not one this chat can use' : 'Prism could not pass it on';
  chat.modelError = why;
  chip();
  note(`The model was not changed: ${why}. The chat stays on ${chipText()}. Pick it again to try once more.`, true, e.message);
}
async function loadChoices() {
  if (!chat.path || !rpc.up) return;
  const path = chat.path;
  try {
    const c = await rpc.call('chat.choices', { path });
    if (path !== chat.path) return;
    models.path = path; models.choices = c; models.byPath.set(path, c);
    refreshInstallCard(c);
    const key = activeHarness(c, pick().model);
    if (key && key !== 'claude') {
      try { await queryHarness(c, path, key, false); } catch (e) { toast(e.message); }
    }
  } catch (e) { return; }
  chip();
}
const harnessNames = { claude: 'Claude', opencode: 'OpenCode', codex: 'Codex', pi: 'pi', agy: 'agy' };
// A model with the harness that runs it. The harness is left off where it adds nothing: a Claude
// model on Claude Code already names it. It stays for the rest (an OpenCode model, a Claude model
// reached through OpenCode), where it says how the model is reached.
const routed = (name, key) => harnessNames[key] && !(key === 'claude' && /^claude\b/i.test(name)) ? `${name} · ${harnessNames[key]}` : name;
const routeOf = (c, value) => c.models.find((m) => m.value === value)?.harness || value?.split(':')[0];
function activeHarness(c, value) {
  const key = routeOf(c, value);
  return c.harnesses?.includes(key) ? key : c.harnesses?.[0] || '';
}
// How each harness's model list stands: loading, or why it could not be listed. The picker says so
// in words instead of showing a list that is only Auto.
const listing = {};
async function queryHarness(c, path, harness, refresh) {
  listing[harness] = { loading: true };
  try {
    const reply = await rpc.call('chat.choices', { path, harness, refresh });
    c.models = c.models.filter((m) => m.value === 'auto' || m.harness !== harness)
      .concat(reply.models.filter((m) => m.value !== 'auto' && m.harness === harness));
    delete listing[harness];
  } catch (e) {
    listing[harness] = { error: e.message || 'the list did not come back' };
    throw e;
  }
}
// Changing the harness browses its list. Only choosing a model changes the next message.
function harnessPicker(c, path, current, label, draw) {
  if (!c.harnesses) return null;
  if (!current) return h('span', { class: 'ui-secondary' }, 'No harness installed');
  const load = async (key, refresh) => {
    draw(key);
    if (!rpc.up) { toast('Reconnecting…'); return; }
    try {
      await queryHarness(c, path, key, refresh);
    } catch (e) { if (!e.link) toast(e.message); }
    draw();
  };
  return h('div', { class: 'app-harness' },
    h('select', { class: 'ui-input', 'aria-label': label, onchange: (e) => load(e.target.value, false) },
      c.harnesses.map((key) => h('option', { value: key, selected: current === key }, harnessNames[key]))),
    h('button', { type: 'button', class: 'ui-btn', onclick: () => load(current, true) }, 'Refresh'));
}
const EFFORT = { '': 'Default', off: 'Off', minimal: 'Minimal', low: 'Low', medium: 'Medium', high: 'High', xhigh: 'Extra high', max: 'Maximum', ultra: 'Ultra', persistent: 'Persistent', none: 'None' };
// A model's own words for a level: a model whose thinking is only on or off reads On for its level.
const effortWord = (m, e) => (m && m.on_off && e && e !== 'off' ? 'On' : EFFORT[e] || e);
// A model in a list: its name, and for a model of your own the model id it runs beside it.
// `alone`: a list of one harness's models (its harness is chosen above it), so no " · Claude".
const pickWords = (x, alone) => {
  const name = x.value.startsWith(x.harness + ':') ? x.name : x.own && x.id && x.id !== x.label ? `${x.label} · ${x.id}` : x.name || x.label;
  return alone ? name : routed(name, x.harness);
};
function choiceOf(value) {
  const c = models.choices;
  // A pick that is a backend model id (an older page or holder saved one) is the entry that runs it.
  return c && (c.models.find((m) => m.value === value) || (value && value !== 'auto' ? c.models.find((m) => m.own && m.id === value) : undefined));
}
// Auto is the one meta choice; each answer carries the model that gave it.
function modelWords(m) {
  if (!m || m.value === 'auto') return 'Auto';
  return routed(m.name || m.label, m.harness);
}
function chipText() {
  const p = pick();
  const m = choiceOf(p.model);
  if (!m && p.model?.includes(':')) {
    const key = p.model.split(':')[0];
    return routed(p.model.slice(key.length + 1), key);
  }
  const effort = p.effort !== null && p.effort !== undefined ? p.effort : (models.choices ? models.choices.effort : '');
  const words = modelWords(m || { value: p.model, label: p.model });
  if (m && !m.efforts.length) return words;
  // The default of a model pi runs is its entry's own thinking, not the Claude effort setting.
  if (m && m.own && !p.effort && m.value !== models.choices.model) return `${words} · Default`;
  return `${words} · ${effortWord(m, effort)}`;
}
// One round button in the box: Send (an arrow) when there is something to send, Stop (a square)
// while the agent works and the box is empty, and dimmed when there is nothing to do.
function updateSend() {
  const b = $('#send');
  const box = $('#message');
  if (!b || !box) return;
  const has = !chat.waiting && (box.value.trim() !== '' || chat.attach.some((a) => a.state === 'done' || a.state === 'converting'));
  const stop = chat.waiting || (chat.busy && !has);
  const mode = chat.waiting ? 'wait' : stop ? 'stop' : 'send';
  if (b.dataset.mode !== mode) {
    b.dataset.mode = mode;
    setKids(b, icon(stop ? 'stop' : 'send'));
    b.setAttribute('aria-label', chat.waiting ? chatWords.stop : stop ? 'Stop' : 'Send (Enter)');
  }
  b.disabled = !stop && !has;
  box.placeholder = chat.busy ? 'Queue a message' : modeNow() === 'plan' ? 'What do you want to plan?' : 'Message';
  // A chat keeps its sessions in .prism: a folder that could not be set up cannot run one.
  const why = setupFailed(chat.path);
  box.disabled = !!why;
  if (why) { box.placeholder = why; b.disabled = true; }
}
function chip() {
  const el = $('#model-chip');
  if (!el) return;
  const c = models.choices;
  el.hidden = false;
  const lbl = $('.lbl', el);
  const [model, ...rest] = chipText().split(' · ');
  setKids(lbl, model, rest.length ? h('span', { class: 'app-effort' }, ` ${rest.join(' · ')}`) : null);
  // Red while the last choice was not taken.
  el.classList.toggle('failed', !!chat.modelError);
  el.setAttribute('aria-label', chat.modelError ? `Model not changed (${chat.modelError}). Model and effort: ${chipText()}` : `Model and effort: ${chipText()}`);
}

// A bottom sheet on a phone, a small dialog on a wide screen; closed by a tap outside it.
function sheet(id, title, body, foot) {
  let d = document.getElementById(id);
  if (d) d.remove();
  d = h('dialog', { class: 'ui-sheet app-sheet', id, 'aria-labelledby': `${id}-title` },
    h('div', { class: 'ui-dialog-head' }, h('h2', { id: `${id}-title` }, title),
      h('button', { class: 'ui-btn ui-btn-quiet', type: 'button', onclick: () => d.close() }, 'Close')),
    h('div', { class: 'ui-dialog-body' }, body),
    foot ? h('div', { class: 'ui-dialog-foot' }, foot) : null);
  d.addEventListener('click', (e) => { if (e.target === d) d.close(); });
  d.addEventListener('close', () => d.remove());
  document.body.append(d);
  d.showModal();
  return d;
}
// Ask before something that cannot be undone; resolves true for yes.
function confirmIt(title, text, yes) {
  return new Promise((resolve) => {
    let answered = false;
    const done = (v) => { answered = true; d.close(); resolve(v); };
    const d = sheet('confirm', title, h('p', {}, text), [
      h('button', { class: 'ui-btn', type: 'button', onclick: () => done(false) }, 'Keep it'),
      h('button', { class: 'ui-btn ui-btn-danger', type: 'button', onclick: () => done(true) }, yes)]);
    d.addEventListener('close', () => { if (!answered) resolve(false); });
  });
}

async function modelSheet() {
  // A tap before the choices arrived (a slow link, a just-opened chat) waits for them.
  if (!models.choices || models.path !== chat.path) await loadChoices();
  const c = models.choices;
  if (!c) { toast("The models couldn't be loaded. Try again in a moment."); return; }
  if (c.harnesses?.length === 0) return revealSetting('models');
  let harness = activeHarness(c, pick().model);
  const draw = () => {
    const p = pick();
    const m = choiceOf(p.model) || choiceOf('auto');
    const item = (on, label, caption, onclick) => h('button', {
      class: 'ui-menu-item app-choice', type: 'button', role: 'menuitemradio', 'aria-checked': String(on), onclick,
    }, h('span', { class: 'app-check-mark', 'aria-hidden': 'true' }, on ? '✓' : ''),
    h('span', { class: 'app-choice-main' }, h('span', {}, label), caption ? h('span', { class: 'app-choice-cap' }, caption) : null));
    const one = (x) => item(x.value === (m ? m.value : 'auto'),
      x.value === 'auto' ? 'Auto' : pickWords(x, !!c.harnesses),
      x.value.startsWith('pi:') ? x.value.slice(3).split('/')[0] : null,
      () => {
        const fit = nearestEffort(p.effort, x.efforts, x.on_off);
        if (p.effort && fit !== p.effort) toast(fit ? `${x.name || x.label} doesn't take ${EFFORT[p.effort] || p.effort}; effort is now ${effortWord(x, fit)}.` : `${x.name || x.label} sets its own thinking.`);
        harness = activeHarness(c, x.value);
        setPick({ model: x.value, effort: fit }); draw();
      });
    const auto = c.models.filter((x) => x.value === 'auto').map(one);
    // The picker offers what Settings > Models shows; a model above it is reached only through
    // Auto's cost card (the one the chat is on stays listed).
    const list = c.models.filter((x) => x.value !== 'auto' && (!c.harnesses || x.harness === harness) && (x.pick !== false || x.value === p.model)).map(one);
    const efforts = m && (!harness || m.harness === harness) ? m.efforts : [];
    const effort = p.effort;
    setKids(body, 
      h('div', { class: 'ui-menu', role: 'menu', 'aria-label': 'Auto' }, auto),
      harnessPicker(c, chat.path, harness, 'Harness', (key) => { if (key) harness = key; draw(); }),
      h('div', { class: 'ui-menu-heading' }, 'Model'),
      h('div', { class: 'ui-menu', role: 'menu', 'aria-label': 'Model' }, list),
      listing[harness]?.loading ? h('p', { class: 'ui-secondary', 'data-listing': 'loading' }, 'Loading models…') : null,
      listing[harness]?.error ? h('p', { class: 'ui-secondary app-listing-error', role: 'alert', 'data-listing': 'error' },
        `${harnessNames[harness] || harness} models could not be listed. ${listing[harness].error}${/[.!]$/.test(listing[harness].error) ? '' : '.'} Press Refresh to try again.`) : null,
      efforts.length ? h('div', { class: 'ui-menu-heading' }, m && m.own ? 'Thinking' : 'Effort') : null,
      efforts.length ? h('div', { class: 'ui-menu', role: 'menu', 'aria-label': 'Effort' },
        item(effort === null || effort === undefined, 'Default', m && m.own ? 'Its own setting' : c.effort ? `Your setting: ${EFFORT[c.effort] || c.effort}` : null,
          () => { setPick({ model: p.model, effort: null }); draw(); }),
        efforts.map((e) => item(effort === e, effortWord(m, e), null, () => { setPick({ model: p.model, effort: e }); draw(); })))
        : null,
      m && m.on_off ? h('p', { class: 'ui-secondary' }, "This model's server only turns thinking on or off, so those are the choices.") : null,
      h('p', { class: 'ui-secondary' }, 'Applies from your next message.'));
  };
  const body = h('div', { class: 'app-sheet-list' });
  draw();
  sheet('model-sheet', 'Model and effort', body, [h('button', { class: 'ui-btn ui-btn-primary', type: 'button', onclick: () => $('#model-sheet').close() }, 'Done')]);
}

function chatTitle() {
  const t = chat.topics;
  if (t && t.name) return t.name;
  const live = (nav.chats.get(chat.path) || []).find((c) => c.session && c.session === chat.id);
  if (live) return live.title;
  return chat.id || (chat.want !== 'new' && chat.want !== 'auto') ? 'Chat' : 'New chat';
}

// An on-screen keyboard (a touch screen that cannot hover) has no Shift+Return, so there Return adds
// a line and the Send button sends. A physical keyboard keeps Enter = send. Checked on each key, as
// a keyboard can be attached later. An iPad with a hardware keyboard still reports a coarse pointer,
// so it cannot be told apart and gets the on-screen rule.
function onScreenKeys() {
  try { return matchMedia('(pointer: coarse)').matches && matchMedia('(hover: none)').matches; } catch (_) { return false; }
}
function enterSends(e) {
  return e.key === 'Enter' && !e.shiftKey && !e.ctrlKey && !e.altKey && !e.metaKey && !e.isComposing && !onScreenKeys();
}
// The label on the on-screen Return key: "return" on a touch screen, else the given word.
function enterHint(word) { return onScreenKeys() ? 'enter' : word; }
function chatView() {
  const view = $('#view-chat');
  if (view.dataset.built === chat.path) return;
  view.dataset.built = chat.path || '';
  if (!chat.path) {
    setKids(view, h('div', { class: 'ui-state' }, h('div', { class: 'ui-state-icon' }, icon('chat')),
      h('h3', {}, 'Choose a project'),
      h('p', {}, 'Pick a project on Home, then talk to Claude about it here.'),
      h('button', { class: 'ui-btn ui-btn-primary', type: 'button', onclick: () => show('home') }, 'Go to Home')));
    return;
  }
  const box = h('textarea', {
    class: 'ui-textarea', id: 'message', rows: '1', 'aria-label': 'Message',
    placeholder: 'Message', enterkeyhint: enterHint('send'), 'aria-controls': 'slash',
    onkeydown: (e) => {
      if (e.isComposing) return;
      if (slashKey(e)) return;
      if (enterSends(e)) { e.preventDefault(); submit(); }
      if (e.key === 'j' && e.ctrlKey) { e.preventDefault(); box.setRangeText('\n', box.selectionStart, box.selectionEnd, 'end'); grow(); }
      if (e.key === 'Escape' && chat.editing) { e.preventDefault(); stopEdit(); box.value = ''; grow(); updateSend(); }
    },
    oninput: () => { grow(); slashTyped(); updateSend(); },
    onpaste: (e) => {
      const got = [...((e.clipboardData && e.clipboardData.files) || [])];
      if (got.length) { e.preventDefault(); attachFiles(got); }
    },
    onblur: () => setTimeout(() => { if (document.activeElement !== box) slashClose(); }, 150),
  });
  // Up to four lines the box grows with its text; past that it scrolls inside itself.
  function grow() {
    const cs = getComputedStyle(box);
    const line = parseFloat(cs.lineHeight) || parseFloat(cs.fontSize) * 1.4;
    const extra = parseFloat(cs.paddingTop) + parseFloat(cs.paddingBottom) + parseFloat(cs.borderTopWidth) + parseFloat(cs.borderBottomWidth);
    box.style.height = 'auto';
    box.style.height = Math.min(box.scrollHeight + 2, line * 4 + extra) + 'px';
  }
  box.addEventListener('focus', () => keyboard(true));
  box.addEventListener('blur', () => setTimeout(() => keyboard(document.activeElement === box), 0));
  setKids(view, 
    h('div', { class: 'app-chathead' },
      h('div', { class: 'app-chatrow app-chatstat', id: 'chat-status' })),
    h('div', { class: 'app-transcript', id: 'transcript', role: 'log', 'aria-live': 'polite', 'aria-label': 'Conversation' }),
    h('form', { class: 'app-composer', onsubmit: (e) => { e.preventDefault(); const m = $('#send').dataset.mode; if (m === 'wait') stopWaiting(); else if (m === 'stop') askStop(); else submit(); } },
      h('button', { class: 'app-jump', type: 'button', id: 'jump-latest', 'aria-label': 'Jump to the latest message', hidden: true,
        onclick: () => jumpLatest() }, icon('down'), h('span', { class: 'app-jump-dot', hidden: true })),
      h('div', { class: 'app-slash ui-menu', id: 'slash', role: 'listbox', 'aria-label': 'Commands', hidden: true }),
      h('div', { class: 'app-box' },
        h('div', { class: 'app-editbar', id: 'editbar', hidden: true }),
        h('div', { class: 'app-refrow', id: 'refs', hidden: true }),
        h('div', { class: 'app-attrow', id: 'attached', hidden: true }),
        box,
        h('div', { class: 'app-composer-row' },
          h('input', { type: 'file', id: 'file-input', multiple: true, accept: 'image/*,*/*', hidden: true, 'aria-hidden': 'true', tabindex: '-1',
            onchange: (e) => { messageFocus(); attachFiles([...e.target.files]); e.target.value = ''; } }),
          h('input', { type: 'file', id: 'shot-input', accept: 'image/*', hidden: true, 'aria-hidden': 'true', tabindex: '-1',
            onchange: (e) => { messageFocus(); attachFiles([...e.target.files]); e.target.value = ''; } }),
          h('button', { class: 'ui-btn ui-btn-quiet app-attach', type: 'button', id: 'attach-btn', 'aria-label': 'Attach or point', onclick: attachSheet }, icon('plus')),
          h('button', { class: 'ui-btn ui-btn-quiet app-modelchip', type: 'button', id: 'model-chip', onclick: modelSheet },
            h('span', { class: 'lbl' }, ''), h('span', { 'aria-hidden': 'true' }, '▾')),
          h('button', { class: 'ui-btn ui-btn-quiet app-modelchip app-modechip', type: 'button', id: 'mode-chip', onclick: modeSheet },
            h('span', { class: 'lbl' }, 'Ask'), h('span', { 'aria-hidden': 'true' }, '▾')),
          h('span', { class: 'grow' }),
          h('button', { class: 'app-sendbtn', type: 'submit', id: 'send', 'aria-label': 'Send (Enter)', disabled: true }, icon('send'))))),
    h('div', { class: 'app-hint' }, onScreenKeys() ? 'Return adds a line. Tap send to send. / lists the commands.' : 'Enter sends. Shift+Enter or Ctrl+J adds a line. / lists the commands.'));
  chat.el = $('#transcript');
  followBottom(chat.el);
  chat.el.addEventListener('touchstart', pressStart, { passive: true });
  chat.el.addEventListener('touchmove', pressMove, { passive: false });
  chat.el.addEventListener('touchend', pressEnd);
  chat.el.addEventListener('touchcancel', pressEnd);
  chat.el.addEventListener('contextmenu', rightClick);
  attachDraw();
  editBar();
  hello();
  status();
  chip();
  modeChip();
}

// ---- the chat's mode: Ask (answers, read-only), Code (edits and runs),
// Plan (Plan it with me in the chat). Shown as a chip beside the model; /ask, /code and /plan too.
const MODES = [
  ['ask', 'Ask', 'Answers questions. It can read the project but never changes it.'],
  ['code', 'Code', 'Edits files and runs commands in the sandbox. You can undo verified edits.'],
  ['plan', 'Plan', 'Plans a change with you, then makes the spec and the cards.'],
];
const modeNow = () => chat.modeQueued || chat.modeWant || chat.mode || 'ask';
function modeChip() {
  const el = $('#mode-chip');
  if (!el) return;
  const m = MODES.find((x) => x[0] === modeNow()) || MODES[0];
  $('.lbl', el).textContent = m[1];
  el.dataset.mode = m[0];
  el.setAttribute('aria-label', `Mode: ${m[1]}`);
  updateSend();
}
async function setMode(mode) {
  if (mode === modeNow()) return;
  // Messages still waiting in the outbox (or being delivered) were typed in the old mode: the change
  // goes in its place behind them, like a model choice, and never overtakes them.
  if (chat.outbox.length) {
    chat.outbox.push({ cid: newCid(), mode });
    chat.modeQueued = mode;
    modeChip();
    flush();
    return;
  }
  if (chat.id) {
    try {
      await rpc.call('session.control', { path: chat.path, id: chat.id, cmd: 'mode', mode });
      chat.mode = mode;
    } catch (e) { if (e.type === 'session_ended' || e.type === 'not_found') chat.modeWant = mode; else return failed(e); }
  } else chat.modeWant = mode;
  modeChip();
}
function modeSheet() {
  const draw = () => setKids(body, h('div', { class: 'ui-menu', role: 'menu', 'aria-label': 'Mode' },
    MODES.map(([v, label, about]) => h('button', {
      class: 'ui-menu-item app-choice', type: 'button', role: 'menuitemradio', 'aria-checked': String(modeNow() === v),
      onclick: async () => { await setMode(v); draw(); },
    }, h('span', { class: 'app-check-mark', 'aria-hidden': 'true' }, modeNow() === v ? '✓' : ''),
    h('span', { class: 'app-choice-main' }, h('span', {}, label), h('span', { class: 'app-choice-cap' }, about))))),
  h('p', { class: 'ui-secondary' }, 'Applies from your next message. You can also type /ask, /code or /plan.'));
  const body = h('div', { class: 'app-sheet-list' });
  draw();
  sheet('mode-sheet', 'Mode', body, [h('button', { class: 'ui-btn ui-btn-primary', type: 'button', onclick: () => $('#mode-sheet').close() }, 'Done')]);
}

// These URLs are embedded in the app by Prism. A project or an RPC error
// can identify a tool, but cannot supply a link.
function installLink(tool, label = tool.get) {
  return h('a', { class: 'app-install-link', href: tool.url, target: '_blank', rel: 'noopener noreferrer' }, label);
}
function revealSetting(id) {
  settings.reveal = id;
  show('settings');
}
function checkSetupButton() {
  return h('button', { type: 'button', class: 'ui-btn', onclick: () => revealSetting('checkup') }, chatWords.install.check);
}
function installIssue(tool, choices) {
  return choices?.harnesses?.includes(tool.key) ? tool.unavailable : tool.missing;
}
function installCard(tool, choices) {
  const guide = chatWords.install;
  const all = !tool || !choices?.harnesses?.some(key => key !== tool.key);
  return h('div', { class: 'app-install', role: 'status', 'data-status': 'needsYou', 'data-missing': tool?.key },
    h('div', { class: 'app-card-top' },
      h('span', { class: 'app-badge' }, icon('warning'), guide.need),
      h('strong', { class: 'app-need-task' }, tool ? installIssue(tool, choices) : guide.start)),
    h('span', { class: 'ui-secondary' }, all ? guide.choose : guide.other),
    h('div', { class: 'app-install-links' }, (all ? guide.tools : [tool]).map(t => installLink(t)), checkSetupButton()));
}
function refreshInstallCard(c) {
  if (!chat.el || !c.harnesses) return;
  const card = $('.app-install', chat.el);
  const tool = chatWords.install.tools.find(t => t.key === card?.dataset.missing);
  if (tool && !c.harnesses.includes(tool.key)) {
    card.replaceWith(installCard(tool, c));
    return;
  }
  card?.remove();
  if (!c.harnesses.length) $('.app-hello', chat.el)?.remove();
  hello(c);
  status();
}
function hello(choices = chat.path === models.path ? models.choices : null) {
  if (chat.el && !chat.el.children.length) {
    if (choices?.harnesses?.length === 0) {
      chat.el.append(installCard(null, choices));
      status();
      return;
    }
    chat.el.append(h('div', { class: 'app-hello' }, h('strong', {}, `${chatWords.ask} ${projectName(chat.path)}`), `Type below and ${onScreenKeys() ? 'tap send' : 'press Enter'}. Type / for the commands.`));
  }
}
// The conversation follows its latest message until the person scrolls up. History arrives in
// pieces and grows after it is drawn (markdown, images, code), so each change of the content or
// of the room re-pins the bottom while following; the scroll position alone decides that.
// A chat opened from its record is not painted while its history streams in: the transcript is
// invisible (still laid out, so the bottom stays pinned) until the session says the history is
// out, then it shows in one frame already at the latest message. A short timer shows it anyway
// should that word never come.
function hideHistory() {
  const t = chat.el;
  if (!t || chat.loading || chat.seq || t.querySelector('.app-msg')) return;
  chat.loading = true; chat.follow = true;
  t.classList.add('loading');
  chat.loadTimers = [setTimeout(() => { if (chat.loading && chat.el === t) t.append(h('div', { class: 'app-loadhint ui-secondary' }, 'Opening the chat…')); }, 150)];
  watchHistory();
}
// The fallback: nothing came for 1.5 s and no word that the history is out.
function watchHistory() {
  const gen = chat.gen;
  clearTimeout(chat.loadIdle);
  chat.loadIdle = setTimeout(() => { if (chat.gen === gen) showHistory(); }, 1500);
}
function showHistory() {
  const t = chat.el;
  for (const x of chat.loadTimers || []) clearTimeout(x);
  clearTimeout(chat.loadIdle);
  chat.loadTimers = null;
  if (!chat.loading) return;
  chat.loading = false;
  if (!t) return;
  t.querySelectorAll('.app-loadhint').forEach((x) => x.remove());
  if (chat.follow) { t.scrollTop = t.scrollHeight; chat.pinned = t.scrollTop; }
  t.classList.remove('loading');
  jumpButton();
}
function pinBottom() {
  const t = chat.el;
  if (!t) return;
  if (chat.follow) { t.scrollTop = t.scrollHeight; chat.pinned = t.scrollTop; jumpButton(); return; }
  chat.unseen = true;
  jumpButton();
}
function jumpButton() {
  const b = $('#jump-latest'), t = chat.el;
  if (!b || !t || !t.clientHeight) return;
  const far = t.scrollHeight - t.scrollTop - t.clientHeight > t.clientHeight;
  if (!far && chat.follow) chat.unseen = false;
  b.hidden = !(far || (chat.unseen && !chat.follow));
  $('.app-jump-dot', b).hidden = !chat.unseen;
}
function jumpLatest() {
  const t = chat.el;
  if (!t) return;
  chat.follow = true; chat.unseen = false; chat.pinned = 0;
  t.scrollTo({ top: t.scrollHeight, behavior: 'smooth' });
  jumpButton();
}
function followBottom(t) {
  chat.follow = true; chat.unseen = false; chat.pinned = 0;
  let raf = 0;
  const pin = () => { cancelAnimationFrame(raf); raf = requestAnimationFrame(() => { if (chat.el === t && chat.follow && t.clientHeight) { t.scrollTop = t.scrollHeight; chat.pinned = t.scrollTop; } jumpButton(); }); };
  t.addEventListener('scroll', () => {
    if (!t.clientHeight) return; // hidden: its position means nothing
    const gap = t.scrollHeight - t.scrollTop - t.clientHeight;
    // Our own scroll to the bottom lands after the content grew again: only a move up from where
    // we pinned (the person's finger) leaves the bottom.
    if (gap < 40) { chat.follow = true; chat.unseen = false; } else if (t.scrollTop < chat.pinned - 4) chat.follow = false;
    jumpButton();
  }, { passive: true });
  // A finger or wheel moving up leaves the bottom at once, before the next scroll event.
  t.addEventListener('wheel', (e) => { if (e.deltaY < 0) chat.follow = false; }, { passive: true });
  new MutationObserver(pin).observe(t, { childList: true, subtree: true, characterData: true, attributes: true, attributeFilter: ['class', 'style', 'open', 'hidden'] });
  new ResizeObserver(pin).observe(t);
  t.addEventListener('load', pin, true);
  t.addEventListener('toggle', pin, true);
}
function add(el) {
  const t = chat.el;
  if (!t) return el;
  const hi = $('.app-hello, .app-install', t);
  if (hi) hi.remove();
  if (chat.partial && chat.partial.isConnected && el !== chat.partial) t.insertBefore(el, chat.partial); else t.append(el);
  pinBottom();
  return el;
}
function note(text, error, details) {
  return add(h('div', { class: 'app-note' + (error ? ' error' : ''), role: error ? 'alert' : null }, text,
    details ? h('details', {}, h('summary', {}, 'Details'), h('pre', {}, details)) : null));
}
// The whole context window of the model the chat runs on now (the one that answered last, else
// the one picked): what the context bar measures against.
function windowNow() {
  if (chat.window) return chat.window;
  const c = models.choices;
  if (!c) return app.window;
  const m = (chat.lastModel && c.models.find((x) => x.value !== 'auto' && (x.id === chat.lastModel || x.value === chat.lastModel)))
    || choiceOf(pick().model) || choiceOf('auto');
  return (m && m.window) || app.window;
}
function status() {
  const el = $('#chat-status');
  if (!el) return;
  crumbs();
  const win = windowNow();
  const pct = chat.tokens !== null ? Math.min(100, Math.round(chat.tokens * 100 / win)) : null;
  let word; let st;
  if (!rpc.up) { word = 'Reconnecting'; st = 'needsYou'; }
  else if (chat.starting || chat.progress) { word = chat.progress || 'Starting'; st = 'running'; }
  else if (chat.status === 'compacting') { word = 'Shortening the conversation'; st = 'running'; }
  else if (chat.status === 'writing') { word = 'Writing the handoff note'; st = 'running'; }
  // A local server with one slot is serving another chat: this one waits its turn.
  else if (chat.status && chat.status.startsWith('busy:')) { word = `${chat.status.slice(5)} busy, waiting for its turn`; st = 'running'; }
  else if (chat.busy) { word = 'Working'; st = 'running'; }
  // Held by a usage limit (purple), with its reset words when the harness gave them.
  else if (chat.limit != null) { word = chat.limit ? `Held by a usage limit, ${chat.limit}` : 'Held by a usage limit'; st = 'usage'; }
  // The setup card asks for a harness: the header says so too (never "Not started" or "Ready").
  else if (chat.el?.querySelector('.app-install')) { word = chatWords.install.need; st = 'needsYou'; }
  else if (chat.id) { word = 'Ready'; st = 'waiting'; }
  else { word = 'Not started'; st = 'waiting'; }
  setKids(el, ...[
    h('span', { class: 'ui-status', 'data-status': st }, st === 'running' ? h('span', { class: 'ui-spinner', 'aria-hidden': 'true' }) : null, word),
    h('span', { class: 'grow' }),
    pct !== null ? h('span', { class: 'ui-num app-ctx', 'data-window': String(win), title: `${thousands(chat.tokens)} of ${thousands(win)}` }, `Context ${pct}%`) : null,
    h('span', { class: 'ui-num' }, `${usd(chat.cost)} this session`)].filter(Boolean));
  updateSend();
}

function resetChat(path, want) {
  // Leave the old session's stream (the session itself keeps running).
  if (chat.id && chat.attached) rpc.call('session.detach', { id: chat.id }).catch(() => {});
  // Messages of the old chat not delivered yet stay with that chat: they go on to its session
  // (a flush running for them carries on; a dropped link sends them when it is back).
  const input = $('#message');
  if (chat.restored && (input?.value || chat.attach.length) && !chat.editing) chat.drafts.unshift({ text: input?.value || '', sent: chat.attach });
  const left = chat.outbox.length || chat.drafts.length ? chat.outbox : null;
  if (left) {
    away.set(left, {
      path: chat.path, id: chat.id, want: chat.want, topics: chat.topics,
      modeWant: chat.modeWant, drafts: chat.drafts,
    });
  }
  for (const a of chat.attach) { if (chat.restored) dropPreview(a); else discardUpload(a); }
  chat.gen++;
  for (const x of chat.loadTimers || []) clearTimeout(x);
  clearTimeout(chat.loadIdle);
  chat.loadTimers = null; chat.loading = false;
  cancelAnimationFrame(chat.frame);
  Object.assign(chat, {
    path, id: null, seq: 0, busy: false, cost: 0, tokens: null, status: null, lastModel: null, refs: [], attach: [], waiting: false, attached: false,
    follow: true, unseen: false, pinned: 0, starting: false, progress: null, ended: false, tools: new Map(), partial: null, partialText: '', own: new Set(), outbox: [], drafts: [], restored: false, pick: null, modelError: null, reopened: false,
    want: want || 'auto', topics: null, pickedTopic: false, asks: new Map(), lastAnswer: null,
    changed: new Set(), shared: new Set(), mode: 'ask', modeWant: null, modeQueued: null, limit: null,
    turn: null, turnTexts: [], lastGroup: null, checkpoints: new Map(),
    curTurn: null, editing: null, follow: false, quietDone: false, window: null,
  });
  side.info = null;
  side.ask++;
  $('#view-chat').dataset.built = '-';
  if (left) deliver(left);
}

async function openChat() {
  if (chat.path !== (app.project || null)) resetChat(app.project || null);
  chatView();
  if (chat.path && rpc.up) {
    if (models.path !== chat.path) loadChoices();
    await join();
  }
  const box = $('#message');
  if (box && matchMedia('(pointer: fine)').matches) box.focus();
}

// Find the running session (when none is known) and attach from the last event seen.
async function join() {
  if (!chat.path || chat.attached || !rpc.up) return;
  const gen = chat.gen;
  if (!chat.id) {
    // A new chat that was asked for never joins a session that runs already (nor do the
    // messages typed in it); a saved chat opens its own.
    if (chat.want === 'new') { status(); return flush(); }
    if (chat.want !== 'auto') { flush(true); return; }
    let rows;
    try { rows = (await rpc.call('sessions', { path: chat.path })).sessions || []; } catch (e) { return failed(e); }
    // A message typed meanwhile made this a new chat.
    if (gen !== chat.gen || chat.id || chat.attached) return;
    if (chat.want !== 'auto') return join();
    const live = rows.find((r) => !r.stale && r.status !== 'stopped' && r.status !== 'error');
    if (!live) { status(); return flush(); }
    chat.id = live.id;
    reclaimQueue();
  }
  attach(gen);
  flush();
}

function attach(gen) {
  chat.attached = true;
  const id = chat.id;
  hideHistory();
  rpc.call('session.attach', { path: chat.path, id, from_seq: chat.seq, sync: true }, (method, p) => {
    if (gen !== chat.gen || p.id !== id) return;
    if (method === 'session.synced') { showHistory(); return; }
    // The model the holder keeps: the picker shows what will answer (unless this page just chose).
    if (method === 'session.model') {
      if (!chat.pick && !chat.outbox.some((m) => m.model !== undefined) && (pick().model || 'auto') !== (p.model || 'auto')) {
        localStorage.setItem(pickKey(), JSON.stringify({ model: p.model || 'auto', effort: pick().effort }));
        chip();
      }
      return;
    }
    if (method !== 'session.event') return;
    if (p.seq <= chat.seq) return;
    chat.seq = p.seq;
    if (chat.loading) watchHistory();
    onEvent(p.event);
  }).then((r) => {
    // A chat that moved on to another session meanwhile (its holder was replaced) keeps it.
    if (gen !== chat.gen || chat.id !== id) return;
    chat.attached = false;
    showHistory();
    if (r && (r.end === 'stopped' || r.end === 'gone')) {
      chat.id = null; chat.seq = 0; chat.busy = false; chat.status = null;
      if (chat.topics && chat.topics.chat) chat.want = chat.topics.chat;
      else if (chat.want === 'auto') chat.want = 'new';
      // A holder that died is not a session that ended: a saved chat opens again at once (once;
      // after that, or for a chat with no record, the next message does it), said in red.
      if (r.end === 'gone') {
        const reopen = chat.want !== 'new' && !chat.reopened;
        chat.reopened = true;
        note(reopen ? 'The program running this chat stopped. Opening the chat again…' : 'The program running this chat stopped. Send a message to go on: the chat opens again.', true);
        status();
        return flush(reopen);
      }
      note('This session has ended. Send a message to go on.');
      status();
      // Messages waiting for it go to the chat opened again.
      flush();
    }
  }, (e) => {
    if (gen !== chat.gen || chat.id !== id) return;
    chat.attached = false;
    showHistory();
    if (!e.link) { chat.id = null; chat.seq = 0; failed(e); }
  });
  status();
}

function failed(e) {
  if (e.link) return;
  const tool = chatWords.install.tools.find(t => t.key === e.harness);
  if (tool) {
    add(installCard(tool, models.choices));
    status();
    return;
  }
  // Not set up: the banner says it once (never a row in the chat, which a reconnect would repeat).
  if (e.type === 'not_initialised') {
    const s = app.summaries.get(chat.path);
    if (s && s.setup !== false) app.summaries.set(chat.path, { ...s, setup: false, setup_error: e.message });
    crumbs();
    status();
    return;
  }
  const words = {
    not_signed_in: 'Claude is not signed in on the computer that runs Prism. Sign in there, then try again.',
    bad_path: 'This project folder was not found.',
    not_found: 'That chat is gone.',
    reopen_failed: 'This chat could not be opened again, so the message was not sent. Try again in a moment.',
  };
  // The same failure again (each reconnect asks again) replaces the row it left, never stacks.
  const key = `${e.type || 'other'}:${words[e.type] ? '' : e.message}`;
  if (chat.el) for (const old of chat.el.querySelectorAll('.app-note.error[data-fail]')) if (old.dataset.fail === key) old.remove();
  note(words[e.type] || 'That did not work. Try again.', true, words[e.type] ? null : e.message).dataset.fail = key;
  status();
}

// What the composer runs itself, the way the desktop app does: runs live on the Runs screen.
function frontEnd(text) {
  const name = text.split(/\s+/)[0];
  const arg = text.slice(name.length).trim();
  if (name === '/run:start') {
    if (!arg) { note('Type what the run should do after /run:start.'); return true; }
    show('runs');
    runs.request = arg;
    startNow();
    return true;
  }
  if (name === '/run:answer') { show('runs'); return true; }
  if (name === '/board') { show('board'); return true; }
  if (name === '/open') {
    const t = viewTarget(arg, chat.path || app.project);
    if (!t) { note(arg ? 'Only web pages (http or https) and files of this project can be opened.' : 'Type a web address or a file of this project after /open.'); return true; }
    openViewer(t);
    return true;
  }
  return false;
}

// While the message box is being typed in on a phone, only it sits above the keyboard: the tab
// bar steps aside, and the conversation keeps the rest of the height, scrolled to the latest.
function keyboard(on) {
  const phone = matchMedia('(max-width: 599px)').matches;
  const vv = window.visualViewport;
  const up = on && phone && (!vv || vv.height < innerHeight - 80 || isBox(document.activeElement));
  document.body.classList.toggle('app-typing', !!up);
  if (app.tab === 'plan') { const t = $('#plan-log'); if (t) t.scrollTop = t.scrollHeight; } else pinBottom();
}
const isBox = (el) => !!el && (el.id === 'message' || el.id === 'plan-answer');
if (window.visualViewport) visualViewport.addEventListener('resize', () => keyboard(isBox(document.activeElement)));

function submit() {
  const box = $('#message');
  const text = box.value.trim();
  const files = chat.attach.filter((a) => a.state === 'done');
  if ((!text && !files.length) || !chat.path) return;
  if (!text.startsWith('/') && chat.attach.some(a => a.state === 'error')) { toast(chatWords.fix); return; }
  // A message waits for its files' conversions (the chips say so) and goes when they end.
  if (!text.startsWith('/') && chat.attach.some((a) => a.state === 'uploading' || a.state === 'converting')) { chat.waiting = true; attachDraw(); return; }
  chat.restored = false;
  box.value = '';
  box.style.height = 'auto';
  updateSend();
  slashClose();
  if (chat.editing && !text.startsWith('/')) {
    const ed = chat.editing;
    stopEdit();
    if (chat.busy) { toast('Wait until the answer is finished.'); box.value = text; return; }
    send(`/msg:edit ${ed.n + 1} ${text}`, true);
    return;
  }
  if (frontEnd(text)) return;
  if (/^\/model(:auto|\s+auto)\s*$/.test(text)) {
    const p = pick();
    chat.pick = { model: 'auto', effort: p.effort };
    localStorage.setItem(pickKey(), JSON.stringify(chat.pick));
    chip();
  }
  send(text, false);
  showDraft();
}

// ---- attachments: photos and files picked or pasted are uploaded to the project at once, shown
// as chips under the message box, and named by their project path in the message.
const MAX_UPLOAD = 20 * 1024 * 1024;
// A picture's preview holds the photo in memory until it is let go: when its chip leaves the
// message box unsent, and once the sent message's picture is drawn (it stays on screen).
function dropPreview(a) { if (a.url) { URL.revokeObjectURL(a.url); a.url = null; } }
function discardUpload(a) {
  dropPreview(a);
  a.removed = true;
  if (a.path) fetch(`/api/upload?path=${encodeURIComponent(a.project)}&discard=${encodeURIComponent(a.path)}`, { method: 'POST' }).catch(() => {});
}
function attachChip(a, remove) {
  const image = a.file && a.file.type.startsWith('image/');
  if (image && !a.url) a.url = URL.createObjectURL(a.file);
  const sent = remove ? null : () => dropPreview(a);
  const busy = a.state === 'uploading' || a.state === 'converting';
  return h('span', { class: 'app-chip' + (image ? ' pic' : '') + (a.state === 'error' || a.failed ? ' failed' : '') + (busy ? ' up' : ''), title: a.name },
    image ? h('img', { class: 'app-thumb', src: a.url, alt: '', onload: sent, onerror: sent }) : h('span', { class: 'app-fileicon', 'aria-hidden': 'true' }, icon(fileIcon(a.name))),
    h('span', { class: 'app-chipname' }, a.name),
    h('span', { class: 'app-filesize' }, a.file.size < 1024 ? `${a.file.size} B` : a.file.size < 1048576 ? `${Math.ceil(a.file.size / 1024)} KB` : `${(a.file.size / 1048576).toFixed(1)} MB`),
    a.state === 'error' && remove ? h('button', { class: 'ui-btn', type: 'button', onclick: () => uploadOne(a, chat.gen) }, chatWords.retry) : null,
    a.state === 'uploading' ? h('span', { class: 'app-chipstate' }, chat.waiting && remove ? `Uploading… · ${chatWords.sends}` : 'Uploading…') : null,
    a.state === 'converting' || (a.state !== 'uploading' && a.words) ? h('span', { class: 'app-chipstate' }, a.state === 'converting' && chat.waiting && remove ? `${a.words} · ${chatWords.sends}` : a.words) : null,
    a.state === 'error' ? h('span', { class: 'app-chipstate' }, a.error || 'Failed') : null,
    remove ? h('button', { class: 'ui-btn ui-btn-quiet app-ref-x', type: 'button', 'aria-label': `Remove ${a.name}`, onclick: remove }, '×') : null);
}
// ---- what the person sees: each message carries the device (viewport, Home Screen mode, touch,
// the screen) and, when they pointed at one, the element. The server turns it into a short block.
let pickedEl = '';
function deviceNow() {
  return {
    width: Math.round(window.innerWidth), height: Math.round(window.innerHeight),
    standalone: !!((window.matchMedia && matchMedia('(display-mode: standalone)').matches) || navigator.standalone),
    touch: navigator.maxTouchPoints > 0 || 'ontouchstart' in window,
    screen: app.tab || '', picked: pickedEl,
  };
}
function describeEl(el) {
  const word = (el.getAttribute('aria-label') || el.textContent || '').trim().replace(/\s+/g, ' ').slice(0, 50);
  const one = (n) => n.tagName.toLowerCase() + (n.id ? `#${n.id}` : '') + [...n.classList].slice(0, 2).map((c) => `.${c}`).join('');
  const up = el.parentElement && el.parentElement !== document.body ? `${one(el.parentElement)} > ` : '';
  return `${up}${one(el)}${word ? ` "${word}"` : ''}`.slice(0, 200);
}
// The + of the message box: what can go with the message.
function attachSheet() {
  // Closing the sheet puts the focus back on +; it goes to the message box, so Enter sends. On a
  // touch screen only once a file is picked, so the keyboard does not cover the file picker.
  const row = (id, words, about, go) => h('button', { class: 'ui-menu-item app-choice', type: 'button', role: 'menuitem', id,
    onclick: () => { $('#attach-sheet').close(); if (!matchMedia('(pointer: coarse)').matches) messageFocus(); go(); } },
    h('span', { class: 'app-choice-main' }, h('span', {}, words), h('span', { class: 'app-choice-cap' }, about)));
  sheet('attach-sheet', 'Add to your message', h('div', { class: 'ui-menu', role: 'menu', 'aria-label': 'Add to your message' },
    row('attach-files', 'Attach photos or files', chatWords.limits, () => $('#file-input').click()),
    row('attach-shot', 'Attach a screenshot', 'A picture of what you see.', () => $('#shot-input').click()),
    row('attach-point', 'Point at something', 'Tap the part of the screen you mean.', pickElement)));
}
function messageFocus() { $('#message')?.focus({ preventScroll: true }); }
// The next tap on the page chooses the element (and does nothing else).
function pickElement() {
  toast('Tap the part of the screen you mean.');
  const take = (ev) => {
    ev.preventDefault(); ev.stopPropagation();
    document.removeEventListener('pointerdown', take, true);
    const swallow = (c) => { c.preventDefault(); c.stopPropagation(); document.removeEventListener('click', swallow, true); };
    document.addEventListener('click', swallow, true);
    setTimeout(() => document.removeEventListener('click', swallow, true), 500);
    pickedEl = describeEl(ev.target);
    attachDraw();
  };
  document.addEventListener('pointerdown', take, true);
}
function attachDraw() {
  const el = $('#attached');
  if (!el) return;
  el.hidden = !chat.attach.length && !pickedEl;
  setKids(el, 
    ...(pickedEl ? [h('span', { class: 'app-chip', id: 'picked-chip', title: pickedEl },
      h('span', { class: 'app-chipname' }, `Pointing at ${pickedEl}`),
      h('button', { class: 'ui-btn ui-btn-quiet app-ref-x', type: 'button', 'aria-label': 'Stop pointing', onclick: () => { pickedEl = ''; attachDraw(); } }, '×'))] : []),
    ...chat.attach.map((a) => attachChip(a, () => { discardUpload(a); chat.attach = chat.attach.filter((x) => x !== a); attachDraw(); })));
  const box = $('#message');
  updateSend();
}
// An iPhone photo is HEIC, which the model cannot read. Safari (and so the phone's Home Screen app)
// decodes it, so it is drawn to a canvas and sent as a JPEG. A browser that cannot decode it sends
// the original, and the computer converts it where it can (a Mac) or says how to share a JPEG.
const HEIC = /\.hei[cf]$/i;
const isHeic = (file) => HEIC.test(file.name || '') || /^image\/hei[cf]/i.test(file.type || '');
const HEIC_MAX_SIDE = 4096;
async function heicToJpeg(file) {
  let source;
  try {
    source = await createImageBitmap(file);
  } catch (e) {
    const url = URL.createObjectURL(file);
    try {
      source = await new Promise((ok, no) => { const img = new Image(); img.onload = () => ok(img); img.onerror = no; img.src = url; });
    } finally { URL.revokeObjectURL(url); }
  }
  const w = source.naturalWidth || source.width;
  const h = source.naturalHeight || source.height;
  if (!w || !h) throw new Error('empty picture');
  const k = Math.min(1, HEIC_MAX_SIDE / Math.max(w, h));
  const canvas = document.createElement('canvas');
  canvas.width = Math.max(1, Math.round(w * k));
  canvas.height = Math.max(1, Math.round(h * k));
  const ctx = canvas.getContext('2d');
  ctx.fillStyle = '#fff';
  ctx.fillRect(0, 0, canvas.width, canvas.height);
  ctx.drawImage(source, 0, 0, canvas.width, canvas.height);
  if (source.close) source.close();
  const blob = await new Promise((ok) => canvas.toBlob(ok, 'image/jpeg', 0.9));
  if (!blob || !blob.size) throw new Error('no jpeg');
  return new File([blob], (file.name || 'photo.heic').replace(HEIC, '') + '.jpg', { type: 'image/jpeg' });
}
async function attachFiles(list) {
  if (!chat.path) return;
  const gen = chat.gen;
  for (let file of list) {
    if (gen !== chat.gen) return;
    if (isHeic(file)) {
      try { file = await heicToJpeg(file); } catch (e) { /* sent as it is: the computer converts it or says how to share a JPEG */ }
      if (gen !== chat.gen) return;
    }
    const name = file.name || (file.type.startsWith('image/') ? `image.${(file.type.split('/')[1] || 'png').replace('jpeg', 'jpg')}` : 'file');
    if (file.size > MAX_UPLOAD) { toast(`${name} is over 20 MB.`); continue; }
    if (!file.size) { toast(`${name} is empty.`); continue; }
    const a = { name, file, project: chat.path, state: 'uploading', path: null, error: '' };
    chat.attach.push(a);
    await uploadOne(a, gen);
  }
}
async function uploadOne(a, gen) {
  a.state = 'uploading';
  attachDraw();
  try {
    const r = await fetch(`/api/upload?path=${encodeURIComponent(chat.path)}&name=${encodeURIComponent(a.name)}`, { method: 'POST', body: a.file });
    const j = await r.json().catch(() => ({}));
    if (!r.ok || !j.path) throw new Error(j.error || "It couldn't be uploaded.");
    a.path = j.path;
    if (a.removed) return discardUpload(a);
    converted(a, j);
  } catch (e) {
    if (gen !== chat.gen) return;
    a.state = 'error';
    a.error = isHeic(a.file) ? "Can't read HEIC. Share it as JPEG." : 'Failed';
    // A message waiting for this file stays in the box; the red chip says what to fix.
    if (chat.waiting) { chat.waiting = false; updateSend(); }
    toast(e.message && e.message !== 'Failed to fetch' ? e.message : `${a.name} couldn't be uploaded.`);
  }
  if (chat.attach.includes(a)) attachDraw();
}
// A staged file's conversion: yellow with its pages while it runs, red with the reason when it
// failed (the original still goes), then ready. A waiting message goes once none runs.
function converted(a, j) {
  a.words = j.words || '';
  a.failed = j.state === 'failed';
  a.state = j.state === 'converting' ? 'converting' : 'done';
  if (a.state === 'converting') setTimeout(() => watchConversion(a), 400);
  else if (chat.waiting && chat.attach.includes(a) && !chat.attach.some((x) => x.state === 'uploading' || x.state === 'converting')) { chat.waiting = false; submit(); }
}
async function watchConversion(a, cancel) {
  if (a.removed || a.state !== 'converting') return;
  try {
    const r = await fetch(`/api/upload?path=${encodeURIComponent(a.project)}&${cancel ? 'cancel' : 'status'}=${encodeURIComponent(a.path)}`, { method: 'POST' });
    const j = await r.json();
    if (a.removed || a.state !== 'converting') return;
    converted(a, j);
  } catch { setTimeout(() => watchConversion(a), 1000); }
  if (chat.attach.includes(a)) attachDraw();
}
// Stop: the conversions a waiting message holds for end; the message stays in the box.
function stopWaiting() {
  chat.waiting = false;
  for (const a of chat.attach) if (a.state === 'converting') watchConversion(a, true);
  attachDraw();
}
// Queue a line for the session; a `quiet` one (a choice made in a sheet) shows no bubble.
function send(text, quiet) {
  const cid = newCid();
  const command = text.startsWith('/');
  // For a harness this server lacks, the setup card comes instead of the message: no bubble that
  // is taken back. Should the message go after all, the session's echo of it draws it.
  const held = !command && !quiet && harnessMissing();
  if (!held) chat.own.add(cid);
  // `@` references go with this message only: the topic's name and where to read it.
  const refs = command || quiet ? [] : (chat.refs || []);
  chat.refs = [];
  refsDraw();
  // Attached files go with this message only: their project paths, never their bytes.
  const sent = command || quiet ? [] : chat.attach.filter((a) => a.state === 'done');
  if (!command && !quiet) { for (const a of chat.attach) if (!sent.includes(a)) dropPreview(a); chat.attach = []; attachDraw(); }
  if (!quiet && !held) {
    const queued = chat.busy && !command ? h('span', { class: 'app-queued' }, 'Queued – read at the next step') : null;
    add(h('div', { class: 'app-msg user' + (command ? ' command' : ''), 'data-cid': cid, 'data-text': text },
      refs.length ? h('span', { class: 'app-refs' }, refs.map((r) => h('span', { class: 'app-ref' }, `@${r.label}`))) : null,
      sent.length ? h('span', { class: 'app-sentfiles' }, sent.map((a) => attachChip(a, null))) : null, text || null, queued));
  }
  const device = command || quiet ? null : deviceNow();
  if (device) { pickedEl = ''; attachDraw(); }
  // Typed in a chat with no session yet: it belongs to this (new) chat, never to a session
  // that is found running later (on a reconnect).
  if (!chat.id && chat.want === 'auto') chat.want = 'new';
  chat.outbox.push({ cid, text, sent, refs: refs.map((r) => r.ref), files: sent.map((a) => a.path), device, pick: pick() });
  watchSend(chat.outbox, cid, quiet);
  flush();
}
// Whether the harness of the chat's model is one this server does not have (as its last list says).
function harnessMissing() {
  const c = chat.path === models.path ? models.choices : null;
  if (!c?.harnesses) return false;
  const value = pick().model || 'auto';
  if (value === 'auto') return c.harnesses.length === 0;
  const key = routeOf(c, value);
  return !!harnessNames[key] && !c.harnesses.includes(key);
}
// Never silence: a choice made in a sheet shows "Sending…" at once; one still not delivered
// after 5 s says so in plain words (and is sent when the link is back); a page that has heard
// nothing for a while checks its link now instead of waiting for the call to time out.
let sendNote = false;
function watchSend(box, cid, quiet) {
  const waiting = () => !retryNotes.has(box) && !(rpc.up && box === chat.outbox && chat.progress) && box.some((m) => m.cid === cid);
  if (quiet) { sendNote = true; setLink('Sending…', 'running'); }
  if (rpc.up && Date.now() - rpc.heard > 10000) rpc.check('send');
  setTimeout(() => {
    if (!waiting()) return;
    sendNote = true;
    setLink('Not sent yet. Reconnecting to Prism…', 'needsYou');
    rpc.note('slow-send', { age_ms: 5000 });
    rpc.wake('send');
  }, 5000);
  setTimeout(() => {
    if (waiting()) setLink("Still not sent. It will go as soon as the connection is back.", 'needsYou');
  }, 20000);
}

// Start the session for the chat that is wanted (a new one, or a saved one). `box`: the queue
// it is started for, which may belong to a chat left meanwhile (it then gets the session, and the
// screen does not follow it).
async function startSession(box) {
  const t = target(box);
  if (!t) return false;
  if (box === chat.outbox) { chat.starting = true; status(); }
  // The model in effect for the first thing waiting (a choice made later applies after it).
  const head = box[0];
  const p = (head && (head.model !== undefined ? { model: head.model, effort: head.effort } : head.pick)) || pick(t.path);
  let id;
  try {
    const params = { path: t.path, routed: true, chat: t.want && t.want !== 'auto' ? t.want : 'new' };
    if (p.model && p.model !== 'auto') params.model = p.model;
    if (p.effort !== null && p.effort !== undefined) params.effort = p.effort;
    id = (await sessionCall(box, 'session.start', params)).id;
  } finally { if (box === chat.outbox) chat.starting = false; }
  const now = target(box);
  if (!now) return false;
  now.id = id;
  if (box !== chat.outbox) return true;
  // A saved chat opened again in place (its session ended or its holder died) replays its
  // conversation: the screen starts over from the note that says why, so nothing shows twice;
  // messages still waiting show again as they reach the chat.
  if (t.want && t.want !== 'new' && t.want !== 'auto' && chat.el && chat.el.querySelector('.app-msg')) {
    setKids(chat.el, ...[...chat.el.querySelectorAll('.app-note.error')].slice(-1));
    for (const m of box) chat.own.delete(m.cid);
    Object.assign(chat, { tools: new Map(), partial: null, partialText: '', turn: null, turnTexts: [], lastGroup: null, curTurn: null, asks: new Map(), lastAnswer: null, checkpoints: new Map() });
  }
  chat.seq = 0;
  attach(chat.gen);
  return true;
}

// An opener and an attached sender can both be waiting for readiness.
async function sessionCall(box, method, params) {
  try {
    return await rpc.call(method, params, (name, p) => {
      if (name === 'session.progress' && box === chat.outbox) {
        chat.progress = p.message;
        status();
      }
    });
  } finally {
    if (box === chat.outbox && chat.progress) { chat.progress = null; status(); }
  }
}

// Queues of chats left before their messages were delivered (outbox -> what it goes to: path,
// id, want, topics, modeWant), and the queues a flush is sending now.
const away = new Map();
const sending = new WeakSet();
const retryNotes = new WeakMap();
// A flush can outlive several visits. Keep its array, including any outstanding send.
function target(box) { return box === chat.outbox ? chat : away.get(box) || null; }
function reclaimQueue() {
  for (const [box, t] of away) {
    if (t.path !== chat.path) continue;
    const saved = chat.want !== 'auto' && chat.want !== 'new' && chat.want;
    if (!(chat.id && chat.id === t.id) && !(saved && (saved === t.want || saved === t.topics?.chat))) continue;
    away.delete(box);
    chat.outbox = box;
    chat.modeWant = t.modeWant;
    chat.id = chat.id || t.id;
    chat.drafts = t.drafts;
    showDraft();
    return;
  }
}

// Refused text stays out of automatic retries. Offer one draft at a time
// without replacing a newer message or an edit.
function showDraft() {
  const input = $('#message');
  if (!chat.drafts.length || !input || input.value || chat.editing) return;
  if (chat.attach.length) return;
  const draft = chat.drafts.shift();
  input.value = draft.text;
  chat.attach = draft.sent || [];
  attachDraw();
  chat.restored = true;
  if (!draft.harness) note('Not sent: ' + input.value, true);
  input.dispatchEvent(new Event('input'));
}

// Send what is waiting, in order; a dropped connection keeps it for the reconnect. The holder
// ignores a `cid` it already has, so a resend never doubles a message. `open`: start the
// session now even with nothing to send (a saved chat shows its conversation).
function flush(open) { return deliver(chat.outbox, open); }
// Each queue is sent on its own: a message leaves its queue only when its own send was taken,
// so a chat switched to meanwhile is never touched, and its flush never waits for this one.
async function deliver(box, open) {
  let t = target(box);
  if (!t || sending.has(box) || (!box.length && !open) || !rpc.up || !t.path) return;
  retryNotes.get(box)?.remove();
  retryNotes.delete(box);
  sending.add(box);
  const here = () => box === chat.outbox;
  if (here() && sendNote && box.length) setLink('Sending…', 'running');
  try {
    if (open && !t.id && !(await startSession(box))) return;
    while (box.length) {
      t = target(box);
      if (!t) return;
      if (!t.id && !(await startSession(box))) return;
      t = target(box);
      if (!t) return;
      const m = box[0];
      const id = t.id;
      // A model choice goes in its place among the messages.
      const choice = m.model !== undefined || m.mode !== undefined;
      let settingMode = !!t.modeWant;
      try {
        if (t.modeWant) {
          const mode = t.modeWant;
          await rpc.call('session.control', { path: t.path, id: t.id, cmd: 'mode', mode });
          if (here()) chat.mode = mode;
          t = target(box);
          if (!t) return;
          if (t.modeWant === mode) t.modeWant = null;
        }
        settingMode = false;
        if (m.mode !== undefined) {
          // A mode change made behind messages: it goes after them, in order.
          await rpc.call('session.control', { path: t.path, id, cmd: 'mode', mode: m.mode });
          if (here()) { chat.mode = m.mode; if (chat.modeQueued === m.mode) chat.modeQueued = null; modeChip(); }
        } else if (choice) await sessionCall(box, 'session.model', { path: t.path, id, model: m.model, effort: m.effort });
        else await sessionCall(box, 'session.send', { path: t.path, id, model: m.pick.model || 'auto', effort: m.pick.effort, text: m.text, cid: m.cid, refs: m.refs || [], files: m.files || [], ...(m.device ? { device: m.device } : {}) });
        const i = box.findIndex((x) => x.cid === m.cid);
        if (i >= 0) box.splice(i, 1);
      } catch (e) {
        // Its session ended, or its holder is gone: the chat opens again and the message goes there.
        if (e.type === 'session_ended' || e.type === 'not_found') {
          // Once more at most: a chat whose new holder is gone again is not opened over and over.
          m.reopens = (m.reopens || 0) + 1;
          if (m.reopens > 2) throw Object.assign(new Error(e.message), { type: 'reopen_failed' });
          t = target(box);
          if (!t) return;
          if (t.id === id) {
            if (t.topics && t.topics.chat) t.want = t.topics.chat;
            t.id = null;
            if (here()) { chat.attached = false; chat.seq = 0; chat.busy = false; }
          }
          continue;
        }
        // A choice the session refused: it is dropped and the person is told; the messages after
        // it still carry their own choices.
        if (choice && !settingMode && !e.link && !e.harness && e.type !== 'session_retry') {
          const i = box.findIndex((x) => x.cid === m.cid);
          if (i >= 0) box.splice(i, 1);
          if (here()) { if (m.mode !== undefined) { chat.modeQueued = null; modeChip(); failed(e); } else modelFailed(m, e); }
          else toast('A model change in a chat you left was not made. Open that chat and pick the model again.');
          continue;
        }
        throw e;
      }
    }
  } catch (e) {
    if (e.type === 'session_retry') {
      // Keep picks, files and the original cid at the head of this chat.
      if (here()) {
        if (sendNote) { sendNote = false; setLink(null); }
        const row = note(e.summary, true, e.message);
        retryNotes.set(box, row);
        row.append(h('button', { class: 'ui-btn', type: 'button', onclick: () => rpc.up ? deliver(box, open) : rpc.wake('send') }, e.action));
      } else toast(e.summary);
    } else if (!e.link) {
      // A refusal belongs only to the head, even after a chat switch.
      const refused = box.shift();
      const owner = target(box);
      if (owner && (refused?.text || refused?.sent?.length)) {
        refused.harness = e.harness;
        owner.drafts.push(refused);
        if (here()) {
          chat.own.delete(refused.cid);
          $(`.app-msg.user[data-cid="${CSS.escape(refused.cid)}"]`)?.remove();
        }
      }
      if (here()) {
        failed(e);
        showDraft();
      } else toast('A message in a chat you left could not be sent. Open that chat and send it again.');
      if (box.length) queueMicrotask(() => deliver(box));
    }
  } finally {
    sending.delete(box);
    if (!box.length && !away.get(box)?.drafts.length) away.delete(box);
    if (here()) {
      if (sendNote && !box.length && rpc.up) { sendNote = false; setLink(null); }
      status();
    }
  }
}

// Leave the chat on screen: its session keeps going (several chats of a folder can be live at
// once, each on its own model); the list of chats says which are running.
function leaveChat() {}
function newChat() {
  if (!chat.path) return;
  leaveChat();
  resetChat(chat.path, 'new');
  chatView();
  toast('New chat');
  const box = $('#message');
  if (box) box.focus();
}
function switchChat(c) {
  if ((chat.topics && chat.topics.chat === c.id) || (c.session && c.session === chat.id)) return;
  leaveChat();
  resetChat(chat.path, c.id);
  // The picker shows the model the chat's last holder kept, so it says what will answer.
  if (typeof c.model === 'string' && (pick().model || 'auto') !== (c.model || 'auto')) {
    localStorage.setItem(pickKey(), JSON.stringify({ model: c.model || 'auto', effort: pick().effort }));
  }
  chatView();
  chat.id = c.session || null;
  reclaimQueue();
  if (chat.id && rpc.up) attach(chat.gen);
  flush(true);
}

async function deleteChat(path, c) {
  if (!(await confirmIt('Delete this chat?', `"${c.title}" and all its topics are deleted. This can't be undone.`, 'Delete'))) return;
  try {
    await rpc.call('chat.delete', { path, chat: c.id });
  } catch (e) {
    if (e.link) toast('Reconnecting. Try again in a moment.'); else toast("That chat couldn't be deleted.");
    return;
  }
  toast('Chat deleted');
  nav.chats.set(path, (nav.chats.get(path) || []).filter((x) => x.id !== c.id));
  if (path === chat.path && chat.topics && chat.topics.chat === c.id) {
    resetChat(chat.path, 'new');
    chatView();
  }
}

function topicSheet() {
  const t = chat.topics;
  const name = h('input', { class: 'ui-input', type: 'text', id: 'topic-name', 'aria-label': 'Name of the new topic', placeholder: 'Name (optional)', enterkeyhint: 'go',
    onkeydown: (e) => { if (e.key === 'Enter') { e.preventDefault(); start(); } } });
  const start = () => {
    const n = name.value.trim();
    $('#topic-sheet').close();
    send(n ? `/topic:new ${n}` : '/topic:new', true);
  };
  const choose = (key) => { $('#topic-sheet').close(); send(`/topic:pick ${key}`, true); };
  const rows = t && t.choices ? t.choices.map((c) => h('button', {
    class: 'ui-menu-item app-choice', type: 'button', role: 'menuitemradio', 'aria-checked': String(!!c.on), onclick: () => choose(c.key),
  }, h('span', { class: 'app-check-mark', 'aria-hidden': 'true' }, c.on ? '✓' : ''),
  h('span', { class: 'app-choice-main' }, h('span', {}, c.key === 'auto' ? 'Auto' : c.label),
    c.key === 'auto' ? h('span', { class: 'app-choice-cap' }, 'Prism keeps each message with the topic it belongs to') : null))) : [];
  sheet('topic-sheet', 'Topics', h('div', { class: 'app-sheet-list' },
    rows.length > 1 ? [h('div', { class: 'ui-menu-heading' }, 'Your messages go to'), h('div', { class: 'ui-menu', role: 'menu', 'aria-label': 'Topics' }, rows)]
      : h('p', { class: 'ui-secondary' }, 'This chat has one topic so far. Start a new topic to talk about something else in the same chat.'),
    h('div', { class: 'ui-menu-heading' }, 'New topic'),
    h('div', { class: 'app-fixrow' }, name, h('button', { class: 'ui-btn ui-btn-primary', type: 'button', onclick: start }, 'Start new topic'))));
}

// ---- the command popup: typing / lists the commands of the chat, filtered as you type
const slash = { list: [], at: 0, ask: 0, open: false, mode: 'cmd' };
const AT = /(^|\s)@([^\s@]*)$/;
// The `@` chips under the message box; × takes one off.
function refsDraw() {
  const el = $('#refs');
  if (!el) return;
  const refs = chat.refs || [];
  el.hidden = !refs.length;
  setKids(el, ...refs.map((r, n) => h('span', { class: 'app-ref' }, `@${r.label}`,
    h('button', { class: 'ui-btn ui-btn-quiet app-ref-x', type: 'button', 'aria-label': `Remove reference ${r.label}`,
      onclick: () => { chat.refs.splice(n, 1); refsDraw(); } }, '×'))));
}
// Typing @ lists this project's topics, from every chat, filtered as you type.
async function refsTyped(q) {
  const ask = ++slash.ask;
  let list;
  try { list = (await rpc.call('chats', { path: chat.path })).chats || []; } catch (e) { return; }
  const box = $('#message');
  if (ask !== slash.ask || !box || !AT.test(box.value)) return;
  const here = chat.topics && chat.topics.chat;
  const all = [];
  for (const c of list.sort((a, b) => b.last_used - a.last_used)) {
    for (const t of c.threads || []) all.push({ ref: `${c.id}/${t.id}`, label: t.label || c.title, chat: c.id === here ? 'This chat' : c.title });
  }
  const ql = q.toLowerCase();
  slash.list = all.filter((x) => !ql || x.label.toLowerCase().includes(ql) || x.chat.toLowerCase().includes(ql)).slice(0, 30);
  slash.at = 0; slash.mode = 'ref';
  slashDraw();
}
function slashClose() {
  slash.open = false;
  const el = $('#slash');
  if (el) el.hidden = true;
  const box = $('#message');
  if (box) box.removeAttribute('aria-activedescendant');
}
async function slashTyped() {
  const box = $('#message');
  const at = box && box.value.match(AT);
  if (at && chat.path && rpc.up) { refsTyped(at[2]); return; }
  const m = box && box.value.match(/^\/(\S*)$/);
  if (!m || !chat.path || !rpc.up) { slashClose(); return; }
  const ask = ++slash.ask;
  let list;
  try { list = (await rpc.call('slash.list', { path: chat.path, query: m[1] })).commands || []; } catch (e) { return; }
  if (ask !== slash.ask || !box.value.match(/^\/(\S*)$/)) return;
  slash.list = list; slash.at = 0; slash.mode = 'cmd';
  slashDraw();
}
function slashDraw() {
  const el = $('#slash');
  const box = $('#message');
  if (!el) return;
  el.setAttribute('aria-label', slash.mode === 'ref' ? 'Topics' : 'Commands');
  if (slash.mode === 'ref') {
    setKids(el, h('div', { class: 'ui-menu-heading', role: 'presentation' }, slash.list.length ? 'Point to a topic' : 'No topic matches'),
      ...slash.list.map((c, n) => h('div', {
        class: 'ui-menu-item app-slashitem', role: 'option', id: `slash-${n}`, 'aria-selected': String(n === slash.at),
        onmousedown: (e) => e.preventDefault(), onclick: () => { slash.at = n; slashPick(false); },
      }, h('span', { class: 'app-slashname' }, `@${c.label}`), h('span', { class: 'app-slashabout' }, c.chat))));
  } else if (!slash.list.length) {
    setKids(el, h('div', { class: 'ui-menu-heading' }, 'No command matches'));
  } else {
    const kids = [];
    let last = null;
    slash.list.forEach((c, n) => {
      const cat = c.category || 'other';
      if (cat !== last) {
        kids.push(h('div', { class: 'ui-menu-heading', role: 'presentation' }, cat[0].toUpperCase() + cat.slice(1)));
        last = cat;
      }
      kids.push(h('div', {
        class: 'ui-menu-item app-slashitem', role: 'option', id: `slash-${n}`, 'aria-selected': String(n === slash.at),
        onmousedown: (e) => e.preventDefault(), onclick: () => { slash.at = n; slashPick(true); },
      }, h('span', { class: 'app-slashname' }, `/${c.name}`, c.args ? h('span', { class: 'app-slashargs' }, ` ${c.args}`) : null),
      h('span', { class: 'app-slashabout' }, c.about)));
    });
    setKids(el, ...kids);
  }
  el.hidden = false;
  slash.open = true;
  if (slash.list.length) box.setAttribute('aria-activedescendant', `slash-${slash.at}`);
  const sel = $(`#slash-${slash.at}`);
  if (sel) sel.scrollIntoView({ block: 'nearest' });
}
// Put the chosen command in the box; `go`: a command that takes no words is sent at once.
function slashPick(go) {
  const c = slash.list[slash.at];
  const box = $('#message');
  if (!c) return;
  if (slash.mode === 'ref') {
    box.value = box.value.replace(AT, '$1');
    chat.refs = (chat.refs || []).filter((r) => r.ref !== c.ref).concat([{ ref: c.ref, label: c.label }]);
    refsDraw();
    slashClose();
    box.focus();
    return;
  }
  box.value = c.completion;
  slashClose();
  box.focus();
  if (go && !c.completion.endsWith(' ')) submit();
}
function slashKey(e) {
  if (!slash.open) return false;
  const n = slash.list.length;
  if (e.key === 'ArrowDown' && n) { e.preventDefault(); slash.at = (slash.at + 1) % n; slashDraw(); return true; }
  if (e.key === 'ArrowUp' && n) { e.preventDefault(); slash.at = (slash.at + n - 1) % n; slashDraw(); return true; }
  if (e.key === 'Tab' && n) { e.preventDefault(); slashPick(false); return true; }
  if (e.key === 'Enter' && !e.shiftKey && n) { e.preventDefault(); slashPick(true); return true; }
  if (e.key === 'Escape') { e.preventDefault(); slashClose(); return true; }
  return false;
}

function askStop() {
  const d = $('#confirm-stop');
  d.showModal();
}
async function stopNow() {
  $('#confirm-stop').close();
  if (!chat.id) return;
  try {
    await rpc.call('session.control', { path: chat.path, id: chat.id, cmd: 'interrupt', ordered: true });
  } catch (e) { failed(e); }
}

function toolSummary(name, input) {
  const v = input && typeof input === 'object' ? input : {};
  const pick1 = (keys) => { for (const k of keys) if (typeof v[k] === 'string') return v[k]; return null; };
  let s;
  if (name === 'Bash') s = pick1(['command']);
  else if (name === 'Grep' || name === 'Glob') s = pick1(['pattern']);
  else s = pick1(['file_path', 'path', 'command', 'pattern', 'url']);
  if (s === null) s = typeof input === 'string' ? input : JSON.stringify(input || {});
  s = s.replace(/\s+/g, ' ');
  return s.length > 120 ? s.slice(0, 119) + '…' : s;
}

function finishTools() {
  for (const [, t] of chat.tools) if (!t.done) setTool(t, false, '');
}
// What a tool was asked, in full: the command, the file and its change, or the input as data.
function toolInput(name, input) {
  const v = input && typeof input === 'object' ? input : {};
  if (typeof v.command === 'string') return { label: 'Command', text: v.command };
  if (name === 'Edit' && typeof v.file_path === 'string') {
    const lines = (s, mark) => String(s || '').split('\n').map((l) => mark + l).join('\n');
    return { label: v.file_path, text: `${lines(v.old_string, '- ')}\n${lines(v.new_string, '+ ')}` };
  }
  if (name === 'Write' && typeof v.file_path === 'string') return { label: v.file_path, text: String(v.content || '') };
  return { label: 'Input', text: typeof input === 'string' ? input : JSON.stringify(input || {}, null, 2) };
}
// The open card: the exact input with Copy, then the output in a box that scrolls on its own.
// The file a tool call reads or writes, when it names one.
const toolFile = (input) => (input && typeof input === 'object' && typeof (input.file_path || input.path) === 'string' ? input.file_path || input.path : null);
function toolBody(name, input) {
  const inp = toolInput(name, input);
  const lang = langOf(toolFile(input));
  let html = null;
  // A file's contents or its change, coloured by the file's type.
  if (lang && name === 'Write') html = colour(inp.text, lang);
  else if (lang && name === 'Edit') {
    html = inp.text.split('\n').map((l) => {
      const kind = l.startsWith('- ') ? 'del' : l.startsWith('+ ') ? 'add' : '';
      return `<span class="app-tl ${kind}">${esc(l.slice(0, 2))}${colour(l.slice(2), lang)}</span>`;
    }).join('\n');
  }
  return h('div', { class: 'app-tool-body' },
    h('div', { class: 'app-tool-head' }, h('span', { class: 'app-tool-label' }, inp.label),
      copyBtn('Copy input', `Copy the ${name} input`, () => inp.text)),
    html !== null ? h('pre', { class: 'app-tool-in', tabindex: '0', html }) : h('pre', { class: 'app-tool-in', tabindex: '0' }, inp.text));
}
// A small Copy button; `text` is read when it is pressed, so it always copies the whole text, never
// only what the box shows.
function copyBtn(words, label, text) {
  return h('button', { class: 'ui-btn ui-btn-quiet app-copy', type: 'button', 'aria-label': label, onclick: (e) => { e.stopPropagation(); copyText(text()); } },
    icon('copy'), h('span', {}, words));
}
function setTool(t, isError, preview, chars) {
  t.done = true;
  t.el.dataset.status = isError ? 'error' : 'ok';
  const i = $('.app-icon-wrap', t.el.firstChild);
  i.replaceWith(icon(isError ? 'error' : 'ok'));
  if (!preview) return;
  // What a Read returned is the file: coloured by its type.
  const lang = !isError && /^read$/i.test(t.name || '') ? langOf(toolFile(t.input)) : null;
  // The output scrolls inside its box; Copy takes all of it.
  const out = lang
    ? h('pre', { class: 'app-tool-out', tabindex: '0', 'aria-label': 'Output', html: colour(preview, lang) })
    : h('pre', { class: 'app-tool-out', tabindex: '0', 'aria-label': isError ? 'Error' : 'Output' }, preview);
  const cut = chars > preview.length ? h('span', { class: 'ui-secondary' }, `The first ${preview.length.toLocaleString()} of ${chars.toLocaleString()} characters.`) : null;
  const inp = toolInput(t.name, t.input).text;
  $('.app-tool-body', t.el).append(
    h('div', { class: 'app-tool-head' }, h('span', { class: 'app-tool-label' }, isError ? 'Error' : 'Output'), cut,
      copyBtn('Copy output', `Copy the ${t.name} output`, () => preview),
      copyBtn('Copy both', `Copy the ${t.name} input and output`, () => `${inp}\n\n${preview}`)),
    out);
}

// ------------------------------------------------------------------ the activity of a turn
// Thinking and tool calls of one turn go in one group; only the answer stays outside it. While
// the turn runs the group is open (half the conversation's height, scrolled as it fills); when it
// ends it folds to one row that says what was done.
function actAdd(el) {
  const t = turnGroup();
  const b = t.body;
  const stick = b.scrollHeight - b.scrollTop - b.clientHeight < 60;
  b.append(el);
  if (stick) b.scrollTop = b.scrollHeight;
  const tr = chat.el;
  if (tr && chat.follow) pinBottom();
  return el;
}
function groupEl(open) {
  const words = h('span', { class: 'app-actwords' }, open ? 'Working' : '');
  const sum = h('summary', { class: 'app-actsum' }, h('span', { class: 'app-actstate' }, icon(open ? 'running' : 'ok')), words,
    h('span', { class: 'app-actundo' }));
  const body = h('div', { class: 'app-actbody' });
  const el = h('details', { class: 'app-activity', 'data-status': open ? 'running' : 'ok', role: 'group', 'aria-label': 'What it did' }, sum, body);
  if (open) el.open = true;
  return { el, body, words, kinds: [], thought: false, live: null, liveText: '' };
}
function turnGroup() {
  if (chat.turn && chat.turn.el.isConnected) return chat.turn;
  const t = groupEl(true);
  t.body.style.maxHeight = Math.max(160, Math.round((chat.el ? chat.el.clientHeight : innerHeight) * 0.5)) + 'px';
  // The group goes before what the turn said so far; that text is a step of the turn now.
  const first = chat.turnTexts.find((e) => e.isConnected);
  if (first && first.parentNode === chat.el) chat.el.insertBefore(t.el, first); else add(t.el);
  chat.turn = t;
  takeTexts();
  return t;
}
// Answers said between steps move into the group, in order; only the last one stays outside.
function takeTexts() {
  const t = chat.turn;
  if (!t) return;
  for (const e of chat.turnTexts) if (e.isConnected && e.parentNode !== t.body) { e.classList.add('app-step'); t.body.append(e); }
  chat.turnTexts = [];
}
const ACT_KINDS = [
  [/^read$/i, 'read', 'file', 'files'],
  [/^(grep|glob|ls|find)$/i, 'searched', 'time', 'times'],
  [/^(edit|multiedit|write|notebookedit)$/i, 'edited', 'file', 'files'],
  [/^bash$/i, 'ran', 'command', 'commands'],
  [/^(websearch|webfetch)$/i, 'looked up', 'page', 'pages'],
];
// One line for what a turn did: "Thought, read 2 files, ran 1 command".
function actWords(names, thought, edited) {
  const counts = new Map();
  for (const n of names) {
    const k = ACT_KINDS.find(([re]) => re.test(n || '')) || [null, 'used', 'tool', 'tools'];
    const key = k[1];
    const c = counts.get(key) || { n: 0, k };
    c.n++; counts.set(key, c);
  }
  if (edited && counts.has('edited')) counts.get('edited').n = edited;
  const parts = [...counts.values()].map(({ n, k }) => `${k[1]} ${n} ${n === 1 ? k[2] : k[3]}`);
  if (thought) parts.unshift('thought');
  const line = parts.join(', ');
  return line ? line[0].toUpperCase() + line.slice(1) : 'Done';
}
function thinkingEl() {
  const text = h('div', { class: 'app-thinktext' });
  const el = h('details', { class: 'app-thinking', open: true }, h('summary', {}, icon('think'), h('span', {}, 'Thinking')), text);
  return { el, text };
}
function onThinking(piece, whole) {
  const t = turnGroup();
  t.thought = true;
  if (!t.live) { t.live = thinkingEl(); t.liveText = ''; actAdd(t.live.el); }
  t.liveText = whole !== null ? whole : t.liveText + piece;
  const b = t.body;
  const stick = b.scrollHeight - b.scrollTop - b.clientHeight < 60;
  t.live.text.textContent = t.liveText;
  if (stick) b.scrollTop = b.scrollHeight;
  // A whole block ends this one; the next piece starts another.
  if (whole !== null) t.live = null;
}
// The turn ended: the group folds to its one row; its thinking folds too.
function finishTurn(failed) {
  const t = chat.turn;
  chat.turn = null;
  chat.turnTexts = [];
  if (!t || !t.el.isConnected) return;
  t.el.open = false;
  t.el.dataset.status = failed ? 'error' : 'ok';
  setKids($('.app-actstate', t.el), icon(failed ? 'error' : 'ok'));
  t.body.style.maxHeight = '';
  for (const d of t.body.querySelectorAll('.app-thinking')) d.open = false;
  t.words.textContent = actWords(t.kinds, t.thought);
  t.el.setAttribute('aria-label', `What it did: ${t.words.textContent}`);
  chat.lastGroup = t;
}
// A finished turn read back from the chat's file: its row with the tools it used.
function replayActivity(e) {
  const t = groupEl(false);
  for (const [name, line] of e.tools || []) {
    t.kinds.push(name);
    t.body.append(h('div', { class: 'app-tool app-tool-past', 'data-status': 'ok' },
      h('div', { class: 'app-toolrow' }, icon('ok'), h('span', { class: 'name' }, name), h('span', { class: 'what' }, line))));
  }
  t.words.textContent = actWords(t.kinds, false);
  t.el.setAttribute('aria-label', `What it did: ${t.words.textContent}`);
  add(t.el);
  chat.lastGroup = t;
  if (e.checkpoint) checkpointed({ id: e.checkpoint, files: ['?'] }, t, true);
}
// A Code turn's checkpoint: its row and the chat panel offer "Undo this turn".
function checkpointed(e, group, replayed) {
  const files = e.files || [];
  if (!files.length) return;
  if (!replayed) for (const f of files) { const r = relPath(f); if (r) chat.changed.add(r); }
  let g = group || chat.lastGroup;
  if (!g || !g.el.isConnected) { g = groupEl(false); g.words.textContent = 'Changed files'; add(g.el); chat.lastGroup = g; }
  if (!replayed && g.kinds.length) {
    g.words.textContent = actWords(g.kinds, g.thought, files.length);
    g.el.setAttribute('aria-label', `What it did: ${g.words.textContent}`);
  }
  const cp = { id: e.id, files: replayed ? [] : files, undone: false, group: g };
  chat.checkpoints.set(e.id, cp);
  drawUndo(cp);
}
function undoBtn(cp, words) {
  return h('button', { class: 'ui-btn ui-btn-quiet app-undo', type: 'button', 'aria-label': 'Undo this turn', 'data-checkpoint': cp.id,
    onclick: (ev) => { ev.preventDefault(); ev.stopPropagation(); undoTurn(cp); } }, icon('undo'), h('span', {}, words));
}
function drawUndo(cp) {
  const slot = $('.app-actundo', cp.group.el);
  if (!slot) return;
  if (cp.undone) { setKids(slot, h('span', { class: 'app-undone' }, 'Undone')); return; }
  const review = h('button', { class: 'ui-btn ui-btn-quiet', type: 'button', 'aria-label': 'Show changes',
    onclick: (ev) => {
      ev.preventDefault(); ev.stopPropagation();
      show('files');
      openDiff(null, 'Changes this turn', cp);
    } }, 'Changes');
  setKids(slot, review, undoBtn(cp, 'Undo'));
}
async function undoTurn(cp) {
  if (cp.undone || !chat.id) return;
  if (chat.busy) { toast('Wait until the answer is finished, then undo.'); return; }
  const n = cp.files.length;
  const ok = await confirmIt('Undo this turn?', n ? `The ${n === 1 ? 'file' : `${n} files`} this turn changed go back to how they were before it. Files it made are removed.` : 'The files this turn changed go back to how they were before it. Files it made are removed.', 'Undo this turn');
  if (!ok) return;
  try { await rpc.call('session.control', { path: chat.path, id: chat.id, cmd: 'undo', checkpoint: cp.id }); } catch (e) { failed(e); }
}
// The answer while it is written: drawn again at most once a frame, so it never flickers.
function drawPartial() {
  chat.frame = 0;
  if (!chat.partial || !chat.partial.isConnected) return;
  const t = chat.el;
  setKids(chat.partial, ...markdown(stripRule(chat.partialText)));
  pinBottom();
}
function dropPartial() {
  if (chat.partial) { chat.partial.remove(); chat.partial = null; }
  chat.partialText = '';
  cancelAnimationFrame(chat.frame); chat.frame = 0;
}

// The reset of a usage limit in words, as the core says it: "until 6:50" (local time; with the
// date when it is a day away), the harness's own "Resets ..." words, or nothing.
function limitWords(e) {
  if (e.resets_at) {
    const d = new Date(e.resets_at * 1000);
    const clock = `${d.getHours()}:${String(d.getMinutes()).padStart(2, '0')}`;
    if (d.getTime() - Date.now() <= 20 * 3600 * 1000) return `until ${clock}`;
    const day = `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
    return `until ${day} ${clock}`;
  }
  return (e.resets || '').replace(/\.$/, '');
}

function onEvent(e) {
  switch (e.type) {
    case 'user': {
      if (chat.limit != null) { chat.limit = null; status(); }
      const mine = e.cid && chat.own.has(e.cid);
      const files = e.files || [];
      for (const f of files) { const r = relPath(f); if (r) chat.shared.add(r); }
      if (mine && files.length) {
        const chips = $(`.app-msg.user[data-cid="${CSS.escape(e.cid)}"] .app-sentfiles`);
        if (chips) setKids(chips, ...files.map(sentFile));
      }
      if (!mine) {
        add(h('div', { class: 'app-msg user' + (e.text.startsWith('/') ? ' command' : '') + (e.text ? '' : ' files-only'), 'data-text': e.text, 'data-cid': e.cid || null },
          files.length ? h('span', { class: 'app-sentfiles' }, files.map(sentFile)) : null, e.text));
      }
      chat.lastAnswer = null;
      // A new message: what was said before it is not this turn's (a message queued while a turn
      // runs joins that turn's group).
      chat.turnTexts = [];
      if (!chat.busy && chat.turn) finishTurn(false);
      break;
    }
    case 'ask': {
      // Needs you: the question with its choices as buttons, until it is answered.
      // A box to tick goes with whichever choice is made (`-undo` on the key), not with Cancel.
      const tick = e.option ? h('input', { type: 'checkbox', class: 'app-ask-tick', checked: e.option.on ? true : null }) : null;
      const card = h('div', { class: 'ui-card app-need app-ask', 'data-status': 'needsYou', role: 'group', 'aria-label': 'Needs you', 'data-ask': e.id },
        h('p', { class: 'app-ask-text' }, e.text),
        tick ? h('label', { class: 'app-ask-option' }, tick, h('span', {}, e.option.label)) : null,
        h('div', { class: 'app-actions' }, (e.choices || []).map((c, i) => h('button', {
          class: 'ui-btn' + (i === 0 ? ' ui-btn-primary' : ''), type: 'button', 'data-key': c.key,
          onclick: () => choose(e.id, tick && tick.checked && c.key !== 'cancel' ? `${c.key}-${e.option.key}` : c.key),
        }, c.label))));
      chat.asks.set(e.id, { el: card });
      chat.busy = false;
      add(card);
      // A question waits for the person: bring it into view even when the chat is scrolled back to
      // an older message (Resend and Edit of one ask "Delete the later ones?" at the end). One that
      // is answered by the time the frame comes (a record replayed) stays where it is.
      requestAnimationFrame(() => { if (card.isConnected && !card.classList.contains('done')) card.scrollIntoView({ block: 'nearest' }); });
      break;
    }
    case 'answered': {
      const a = chat.asks.get(e.id);
      if (a) {
        a.el.classList.add('done');
        a.el.dataset.status = 'done';
        for (const b of a.el.querySelectorAll('button')) {
          b.disabled = true;
          if (b.dataset.key === e.key || e.key.startsWith(`${b.dataset.key}-`)) { b.setAttribute('aria-pressed', 'true'); b.prepend('✓ '); } else b.remove();
        }
        const t = $('.app-ask-tick', a.el);
        if (t) t.disabled = true;
      }
      // A question about the model goes on to the answer; the others leave the chat as it is.
      if (/^switch-/.test(e.id) || ['replay', 'delete'].includes(e.key.replace(/-undo$/, '')) || e.key === 'go') chat.busy = true;
      break;
    }
    case 'routed':
      chat.busy = true;
      chat.quietDone = e.route === 'compact';
      break;
    case 'init':
      if (e.model) chat.lastModel = e.model;
      break;
    case 'text_delta':
      if (!chat.partial || !chat.partial.isConnected) { chat.partialText = ''; chat.partial = add(answer('', true)); }
      chat.partialText += e.text;
      if (!chat.frame) chat.frame = requestAnimationFrame(drawPartial);
      break;
    case 'text':
      dropPartial();
      chat.lastAnswer = add(answer(e.text));
      if (chat.curTurn) { chat.lastAnswer.dataset.turn = chat.curTurn.n; chat.lastAnswer.dataset.topic = chat.curTurn.topic; }
      chat.turnTexts.push(chat.lastAnswer);
      break;
    case 'turn': {
      // Which message of the topic this is: what the actions menu acts on.
      const all = [...document.querySelectorAll('#transcript .app-msg.user')];
      // By its id; a message shown again without one (an older record) is the last one not placed yet.
      const el = (e.cid && all.find((x) => x.dataset.cid === e.cid)) || all.reverse().find((x) => x.dataset.turn === undefined && !x.classList.contains('command'));
      if (el) { el.dataset.turn = e.n; el.dataset.topic = e.topic; }
      chat.curTurn = { topic: e.topic, n: e.n };
      break;
    }
    case 'rewound': {
      // An Edit or a Resend runs again from message n: it and what came after it go.
      const kids = [...chat.el.children];
      const at = kids.findIndex((x) => x.dataset.turn !== undefined && (x.dataset.topic === undefined || x.dataset.topic === e.topic) && Number(x.dataset.turn) >= e.n);
      if (at >= 0) for (const x of kids.slice(at)) x.remove();
      chat.turn = null; chat.turnTexts = []; chat.lastGroup = null; chat.lastAnswer = null; chat.curTurn = null;
      break;
    }
    case 'handoff':
      add(handoffCard(e));
      chat.busy = false;
      break;
    case 'handoff_done': {
      const card = chat.el && chat.el.querySelector(`[data-note="${CSS.escape(e.id)}"]`);
      if (card) {
        card.dataset.status = 'done'; card.classList.add('done');
        for (const x of card.querySelectorAll('button, textarea')) x.disabled = true;
        const b = card.querySelector(`button[data-key="${e.key}"]`);
        if (b) { b.setAttribute('aria-pressed', 'true'); b.prepend('✓ '); }
      }
      break;
    }
    case 'window':
      chat.window = e.tokens || null;
      status();
      break;
    case 'branched':
      // A new chat came from this one: it shows in the menu, and opens here when asked for here.
      navLoad();
      if (chat.follow) {
        chat.follow = false;
        const c = { id: e.chat, title: e.name };
        nav.chats.set(chat.path, [c, ...(nav.chats.get(chat.path) || []).filter((x) => x.id !== c.id)]);
        setTimeout(() => switchChat(c), 0);
      }
      break;
    case 'thinking_delta':
      onThinking(e.text, null);
      break;
    case 'thinking':
      onThinking('', e.text);
      break;
    case 'mode':
      chat.mode = e.mode || 'ask';
      modeChip();
      break;
    case 'checkpoint':
      checkpointed(e, null, false);
      break;
    case 'undone': {
      const cp = chat.checkpoints.get(e.id);
      if (cp) { cp.undone = true; drawUndo(cp); }
      filesChanged();
      break;
    }
    case 'activity':
      chat.turnTexts = [];
      replayActivity(e);
      break;
    case 'note':
      add(h('div', { class: 'app-note prism' }, e.text));
      break;
    case 'topics': {
      const before = chat.topics && chat.topics.current;
      chat.topics = e;
      if (!before || (e.chat && !(nav.chats.get(chat.path) || []).some((c) => c.id === e.chat))) navLoad();
      if (before && e.current && before !== e.current) add(h('div', { class: 'app-divider', role: 'separator' }, h('span', {}, `Topic: ${e.current}`)));
      crumbs();
      pickWanted();
      break;
    }
    case 'tool_use': {
      const el = h('details', { class: 'app-tool', 'data-status': 'running' },
        h('summary', {}, icon('running'), h('span', { class: 'name' }, e.name), h('span', { class: 'what' }, toolSummary(e.name, e.input))),
        toolBody(e.name, e.input));
      chat.tools.set(e.id, { el, done: false, name: e.name, input: e.input });
      const changed = changedPath(e.name, e.input);
      if (changed) chat.changed.add(changed);
      const g = turnGroup();
      takeTexts();
      if (g.live) g.live = null;
      g.kinds.push(e.name);
      actAdd(el);
      break;
    }
    case 'tool_result': {
      const t = chat.tools.get(e.id);
      if (t) setTool(t, e.is_error, e.preview, e.chars || 0);
      break;
    }
    case 'usage':
      chat.tokens = (e.input_tokens || 0) + (e.cache_read_tokens || 0) + (e.cache_creation_tokens || 0);
      break;
    case 'status':
      chat.status = e.status || null;
      break;
    case 'interrupted':
    case 'done': {
      chat.busy = false;
      chat.status = null;
      navLoad(); // a chat that has just got its first message now shows in the menu
      // A stop keeps what the answer had said so far; the note below says it stopped.
      const kept = e.type === 'interrupted' && chat.partialText.trim() ? chat.partialText : '';
      dropPartial();
      if (kept) {
        chat.lastAnswer = add(answer(kept));
        chat.lastAnswer.classList.add('stopped');
        if (chat.curTurn) { chat.lastAnswer.dataset.turn = chat.curTurn.n; chat.lastAnswer.dataset.topic = chat.curTurn.topic; }
        chat.turnTexts.push(chat.lastAnswer);
      }
      finishTools();
      finishTurn(!!e.is_error);
      filesChanged();
      for (const q of document.querySelectorAll('.app-queued')) q.remove();
      if (e.type === 'interrupted') {
        chat.quietDone = false;
        chat.lastAnswer = null;
        note(e.text);
        break;
      }
      chat.cost += e.cost_usd || 0;
      // Which model answered, and what it cost: on the answer's own row, beside Copy.
      if (chat.quietDone) chat.quietDone = false;
      else if (chat.lastModel || e.cost_usd) {
        const tags = [
          chat.lastModel ? h('span', { class: 'app-model-tag' }, modelName(chat.path, chat.lastModel)) : null,
          e.cost_usd ? h('span', { class: 'app-cost ui-num' }, usd(e.cost_usd)) : null,
        ].filter(Boolean);
        const foot = chat.lastAnswer && chat.lastAnswer.isConnected ? $('.app-foot', chat.lastAnswer) : null;
        if (foot) foot.append(...tags);
        else add(h('div', { class: 'app-actions app-foot alone' }, tags));
      }
      chat.lastAnswer = null;
      if (e.model_rejected) note("Your account can't use this model. Pick another one with the model button below.", true);
      else if (e.is_error) note("That didn't work. Try sending it again.", true, e.result || null);
      break;
    }
    case 'rate_limit':
      // Said in words only; the header and the lists show the held state (purple, not an error).
      if (e.status !== 'allowed' && e.status !== 'allowed_warning') note("You've reached a usage limit for now. Try again a little later.", false);
      break;
    case 'unavailable':
      // Only a usage limit holds the chat; an unreachable server is the fallback card's business.
      if (e.reason === 'usage_limit') { chat.limit = limitWords(e); status(); navLoad(); }
      break;
    case 'compacted':
      note('The conversation was shortened to keep going.');
      break;
    case 'guard_tripped':
      chat.busy = false;
      chat.status = null;
      dropPartial();
      for (const [, tool] of chat.tools) if (!tool.done) setTool(tool, true, '');
      finishTurn(true);
      filesChanged();
      // The holder follows a size stop with its Needs you card.
      if (e.rule === 'max_prompt_tokens' || e.rule === 'max_turns') break;
      note(`Stopped to be safe: ${e.message}`, true);
      break;
    case 'sandbox_unavailable':
      chat.busy = false;
      note('The sandbox could not start, so the message was not run.', true, e.why);
      break;
    case 'error':
      chat.busy = false;
      dropPartial();
      finishTurn(true);
      note('Something went wrong while talking to Claude. It may help to try again.', true, e.message);
      break;
    default:
      break;
  }
  if (SIDE_EVENTS.has(e.type)) sideRefresh();
  status();
}

// ------------------------------------------------------------------ shared pieces of Runs and Settings
function soon(id, title) {
  setKids($(`#view-${id}`), h('div', { class: 'ui-state' }, h('div', { class: 'ui-state-icon' }, icon(id)),
    h('h3', {}, title), h('p', {}, 'Coming soon. For now, use the desktop app for this.')));
}
function noProject(id, what) {
  setKids($(`#view-${id}`), h('div', { class: 'ui-state' }, h('div', { class: 'ui-state-icon' }, icon(id)),
    h('h3', {}, 'Choose a project'),
    h('p', {}, `Pick a project on Home to see ${what}.`),
    h('button', { class: 'ui-btn ui-btn-primary', type: 'button', onclick: () => show('home') }, 'Go to Home')));
}
// One plain sentence and, closed, the technical text.
function errorBox(text, details) {
  return h('div', { class: 'app-note error', role: 'alert' }, text,
    details ? h('details', {}, h('summary', {}, 'Details'), h('pre', {}, details)) : null);
}
function took(ms) {
  const s = Math.round((ms || 0) / 1000);
  if (s < 1) return 'under a second';
  if (s < 60) return `${s} s`;
  return `${Math.floor(s / 60)} min ${s % 60} s`;
}
function whenText(ts) {
  const d = new Date(ts);
  if (isNaN(d)) return '';
  const t = d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
  if (d.toDateString() === new Date().toDateString()) return `Today ${t}`;
  return `${d.toLocaleDateString([], { day: 'numeric', month: 'short' })} ${t}`;
}
function section(id, title, summary, open, body) {
  const d = h('details', { class: 'app-sec', 'data-sec': id },
    h('summary', {}, h('span', { class: 'app-sec-title' }, title), summary ? h('span', { class: 'app-sec-sum' }, summary) : null),
    h('div', { class: 'app-sec-body' }, body));
  d.open = open;
  return d;
}

// ------------------------------------------------------------------ runs
// The calls Prism made for the project (failed ones first, then newest first), the run box, the
// run going now and the card of a run that stopped and waits for a choice.
const RUN_STATE = {
  failed: { word: 'Failed', icon: 'error', status: 'error' },
  done: { word: 'Done', icon: 'ok', status: 'ok' },
};
const DID = {
  Bash: 'Ran a command', Read: 'Read a file', Edit: 'Changed a file', Write: 'Changed a file', MultiEdit: 'Changed a file',
  NotebookEdit: 'Changed a file', Grep: 'Searched the project', Glob: 'Searched the project',
  WebSearch: 'Looked something up', WebFetch: 'Looked something up', Task: 'Asked a subagent', Agent: 'Asked a subagent',
};
const runs = {
  path: null, records: [], earlier: {}, state: null, shown: 25, loaded: false, busy: false, logId: null, logText: '', progress: '',
  result: null, spentBefore: 0, request: '', check: '', picked: null, text: '', error: null, timer: null, reload: null,
};
const watched = new Set();

function runsKind(r) { return r.is_error || r.guard_tripped ? 'failed' : 'done'; }
function spentSoFar() { return runs.records.reduce((a, r) => a + (r.cost_usd || 0), 0); }
function resetRuns(path) {
  clearTimeout(runs.timer); clearTimeout(runs.reload);
  Object.assign(runs, {
    path, records: [], earlier: {}, state: null, shown: 25, loaded: false, busy: false, logId: null, logText: '', progress: '',
    result: null, request: '', check: '', picked: null, text: '', error: null,
  });
}
async function openRuns() {
  if (!app.project) { resetRuns(null); noProject('runs', 'its runs'); return; }
  if (runs.path !== app.project) resetRuns(app.project);
  renderRuns();
  if (rpc.up) await loadRuns();
}
function runsReconnected() {
  if (!app.project) return;
  if (runs.path !== app.project) resetRuns(app.project);
  loadRuns();
  if (runs.busy && runs.logId) followLog(runs.logId);
}
async function loadRuns() {
  const path = runs.path;
  if (!path || !rpc.up) return;
  try {
    const [r, st] = await Promise.all([rpc.call('runs', { path }), rpc.call('run.state', { path }), choicesFor(path)]);
    if (path !== runs.path) return;
    runs.records = r.records || [];
    runs.earlier = r.earlier || {};
    runs.state = st;
    runs.loaded = true;
    runs.error = null;
  } catch (e) {
    if (e.link || path !== runs.path) return;
    runs.error = e.type === 'not_initialised' ? null : "The list of runs couldn't be read.";
    runs.loaded = true;
  }
  watchRuns(path);
  // A run started somewhere else has no log to follow: look again until it is over.
  clearTimeout(runs.timer);
  if (runs.state && runs.state.running && !runs.busy) runs.timer = setTimeout(loadRuns, 3000);
  if (app.tab === 'runs') renderRuns();
}
// The holder can publish the answer after its charge has reached the list.
function watchRuns(path) {
  if (watched.has(path)) return;
  watched.add(path);
  rpc.call('ws.watch', { path }, (method, p) => {
    if (method !== 'ws.event' || !p.event || path !== runs.path) return;
    const done = p.event.type === 'session_event' && p.event.event?.type === 'done';
    if (p.event.type !== 'dispatch_recorded' && !done) return;
    clearTimeout(runs.reload);
    runs.reload = setTimeout(loadRuns, 250);
  }).catch(() => watched.delete(path));
}

async function beginRun(args) {
  runs.busy = true; runs.result = null; runs.progress = 'Starting'; runs.logText = ''; runs.error = null;
  runs.spentBefore = spentSoFar();
  renderRuns();
  try {
    const r = await rpc.call('run', { path: runs.path, args });
    runs.logId = r.log_id;
    await followLog(r.log_id);
  } catch (e) {
    if (e.link) return;
    runs.busy = false;
    runs.result = { ok: false, text: 'The run could not start or go on.', details: e.message };
    renderRuns();
  }
}
function lastLine(text) { return text.split('\n').map((l) => l.trim()).filter(Boolean).pop() || ''; }
async function followLog(id) {
  const path = runs.path;
  runs.logText = '';
  let res;
  try {
    res = await rpc.call('logs', { path, log_id: id, follow: true }, (m, p) => {
      if (m !== 'log' || path !== runs.path) return;
      runs.logText += p.text;
      runs.progress = lastLine(runs.logText) || runs.progress;
      if (app.tab === 'runs') renderRunning();
    });
  } catch (e) { return; }
  if (path !== runs.path) return;
  runs.busy = false; runs.logId = null;
  await loadRuns();
  const cost = ` Cost ${usd(Math.max(0, spentSoFar() - runs.spentBefore))}.`;
  const last = lastLine(runs.logText);
  const code = res.exit_code;
  if (code === 0) {
    // Existing tests the run changed because the request needed it: shown first.
    const tc = (runs.state && runs.state.tests_changed) || [];
    const first = tc.length ? `Existing tests changed, as your request needed (look at them in the diff): ${tc.join(', ')}. ` : '';
    runs.result = { ok: true, text: first + (last === 'done' || !last ? 'Done: the check passed.' : last) + cost };
  }
  // Not done: the agent edited no file. Its last reply follows the headline in the log.
  else if (code === 4) {
    const at = runs.logText.lastIndexOf('nothing changed\n');
    const said = at < 0 ? '' : runs.logText.slice(at).split('\n').slice(2).join('\n').trim();
    runs.result = { ok: false, label: 'Nothing changed', text: `Nothing changed: the agent edited no file, so this is not done.${cost}`, details: said || null };
  }
  else if (code === 3) runs.result = { ok: false, text: `Needs you: pick the next step above.${cost}` };
  else if (code === 2) runs.result = { ok: false, text: last.replace(/^needs you:\s*/i, 'Needs you: ') + cost };
  else runs.result = { ok: false, text: 'The run could not start or go on.', details: runs.logText };
  if (app.tab === 'runs') renderRuns();
}

function startNow() {
  const request = runs.request.trim();
  if (!request || runs.busy || (runs.state && runs.state.running)) return;
  const args = ['run', '--headless'];
  if (runs.check.trim()) args.push('--check', runs.check.trim());
  args.push(request);
  // A new run starts only on committed files: the person commits theirs first, or cancels.
  whenCommitted(runs.path, 'runs', () => { runs.request = ''; beginRun(args); });
}

// ---- uncommitted changes: a build or run never starts on them (never undone, never mixed in)
const commitFirst = { path: null, where: '', files: [], message: '', then: null, busy: false, error: '' };
function commitFirstShow() {
  if (commitFirst.where === 'runs') { if (app.tab === 'runs') renderRuns(); } else if (app.tab === 'plan') renderPlan();
}
function askCommitFirst(path, where, files, message, then) {
  Object.assign(commitFirst, { path, where, files, message: message || `Changes to ${files.slice(0, 3).join(', ')}`, then, busy: false, error: '' });
  commitFirstShow();
}
async function whenCommitted(path, where, then) {
  let r = null;
  // A host without the check still refuses on its side; the start goes ahead here.
  try { r = await rpc.call('git.uncommitted', { path }); } catch (e) { if (e.link) { toast('Reconnecting. Try again in a moment.'); return; } }
  if (r && r.files && r.files.length) { askCommitFirst(path, where, r.files, r.message, then); return; }
  commitFirst.path = null;
  await then();
}
function cancelCommitFirst() { const where = commitFirst.where; commitFirst.path = null; commitFirst.where = where; commitFirstShow(); }
async function commitMine() {
  const c = commitFirst;
  if (c.busy || !c.message.trim()) return;
  c.busy = true; c.error = ''; commitFirstShow();
  try {
    await rpc.call('git.commit_mine', { path: c.path, files: c.files, message: c.message.trim() });
  } catch (e) {
    c.busy = false; c.error = `The commit did not work: ${e.message}`; commitFirstShow(); return;
  }
  const then = c.then;
  c.path = null; c.busy = false; commitFirstShow();
  if (then) await then();
}
function commitFirstCard(where) {
  const c = commitFirst;
  if (!c.path || c.where !== where) return null;
  const n = c.files.length;
  const go = h('button', { class: 'ui-btn ui-btn-primary', type: 'button', id: 'commit-first', disabled: c.busy || !c.message.trim(), onclick: commitMine }, c.busy ? 'Committing…' : (where === 'runs' ? 'Commit and run' : 'Commit and build'));
  const input = h('input', {
    class: 'ui-input', type: 'text', id: 'commit-first-message', 'aria-label': 'Commit message', value: c.message, enterkeyhint: 'go', disabled: c.busy,
    oninput: (e) => { c.message = e.target.value; go.disabled = !c.message.trim(); },
    onkeydown: (e) => { if (e.key === 'Enter' && !e.isComposing && c.message.trim()) { e.preventDefault(); commitMine(); } },
  });
  const list = h('details', { class: 'app-commit-files' }, h('summary', {}, `${n} file${n === 1 ? '' : 's'} not committed`),
    h('ul', {}, c.files.map((f) => h('li', {}, f))));
  list.open = n <= 10;
  return h('div', { class: 'ui-card app-need', id: 'commit-first-card', 'data-status': 'needsYou', role: 'group', 'aria-label': 'Commit your changes first' },
    h('div', { class: 'app-card-top' },
      h('span', { class: 'app-badge' }, icon('person'), 'Commit first'),
      h('span', { class: 'app-need-task' }, where === 'runs' ? 'The run did not start' : 'The build did not start')),
    h('p', { class: 'app-need-why' }, 'These files have changes that are not committed yet. Prism only works on committed files, so it never undoes your edits or mixes them into its own work.'),
    list,
    h('label', { class: 'ui-label', for: 'commit-first-message' }, 'Commit message'), input,
    c.error ? h('p', { class: 'app-need-why', role: 'alert' }, c.error) : null,
    h('div', { class: 'app-actions' }, go, h('button', { class: 'ui-btn', type: 'button', id: 'commit-first-cancel', disabled: c.busy, onclick: cancelCommitFirst }, 'Cancel')));
}
function answerNow(id, text) {
  const args = ['run', '--headless', '--continue', '--option', id];
  if (text) args.push('--text', text);
  runs.picked = null; runs.text = '';
  beginRun(args);
}

function renderRunning() {
  const box = $('#run-live');
  if (!box) return;
  const going = runs.busy || (runs.state && runs.state.running);
  if (!going) { setKids(box); box.hidden = true; return; }
  box.hidden = false;
  setKids(box, h('span', { class: 'ui-status', 'data-status': 'running' }, h('span', { class: 'ui-spinner', 'aria-hidden': 'true' }), 'Running'),
    h('span', { class: 'app-live-text' }, runs.busy ? runs.progress : 'A run is going on this computer.'));
}

function needsYouCard() {
  const rec = runs.state && runs.state.needs_you;
  if (!rec || runs.busy) return null;
  const body = [
    h('div', { class: 'app-card-top' },
      h('span', { class: 'app-badge' }, icon('person'), 'Choose next step'),
      h('span', { class: 'app-need-task' }, runs.state.request ? `Task: ${runs.state.request}` : 'A run stopped and waits for your choice')),
    h('p', { class: 'app-need-why' }, rec.why),
    rec.tried ? h('p', { class: 'ui-secondary' }, `The agent said: ${rec.tried}`) : null,
    rec.tail && rec.tail.trim() ? h('details', { class: 'app-raw' }, h('summary', {}, 'Details'), h('pre', {}, rec.tail)) : null,
  ];
  if (runs.picked) {
    const opt = rec.options.find((o) => o.id === runs.picked);
    const hint = runs.picked === 'split' ? 'The smaller first step, in your words' : 'The fact the agent was missing';
    const go = h('button', { class: 'ui-btn ui-btn-primary', type: 'button', disabled: !runs.text.trim(), onclick: () => answerNow(runs.picked, runs.text.trim()) }, 'Go on');
    const input = h('input', {
      class: 'ui-input', type: 'text', 'aria-label': hint, placeholder: hint, value: runs.text, enterkeyhint: 'go',
      oninput: (e) => { runs.text = e.target.value; go.disabled = !runs.text.trim(); },
      onkeydown: (e) => { if (e.key === 'Enter' && runs.text.trim()) { e.preventDefault(); answerNow(runs.picked, runs.text.trim()); } },
    });
    body.push(h('p', { class: 'app-need-pick' }, opt ? opt.title : ''), input,
      h('div', { class: 'app-actions' }, go, h('button', { class: 'ui-btn', type: 'button', onclick: () => { runs.picked = null; renderRuns(); } }, 'Cancel')));
  } else {
    body.push(h('div', { class: 'app-options' }, rec.options.map((o) => h('div', { class: 'app-option' },
      h('button', {
        class: 'ui-btn' + (o.id === rec.default ? ' ui-btn-primary' : ''), type: 'button',
        onclick: () => { if (o.needs_text) { runs.picked = o.id; runs.text = ''; renderRuns(); } else answerNow(o.id); },
      }, o.id === rec.default ? `${o.title} (suggested)` : o.title),
      h('span', { class: 'app-option-why' }, `${o.reason} Cost: ${o.cost}.`)))));
  }
  return h('div', { class: 'ui-card app-need', 'data-status': 'needsYou', role: 'group', 'aria-label': 'A run needs you' }, body);
}

function runBox() {
  const going = runs.busy || (runs.state && runs.state.running);
  const check = runs.state && runs.state.check;
  const start = h('button', { class: 'ui-btn ui-btn-primary', type: 'button', id: 'run-start', disabled: going || !runs.request.trim(), onclick: startNow }, 'Start');
  const input = h('textarea', {
    class: 'ui-textarea', id: 'run-request', rows: '1', placeholder: 'What should it do?',
    'aria-label': 'What the run should do', enterkeyhint: enterHint('go'), disabled: going,
    oninput: (e) => {
      runs.request = e.target.value; start.disabled = !runs.request.trim();
      e.target.style.height = 'auto'; e.target.style.height = Math.min(e.target.scrollHeight + 2, 160) + 'px';
    },
    onkeydown: (e) => {
      if (e.isComposing) return;
      if (enterSends(e)) { e.preventDefault(); startNow(); }
    },
  });
  input.value = runs.request;
  const checkIn = h('input', {
    class: 'ui-input', type: 'text', 'aria-label': 'Check command for this run', disabled: going,
    placeholder: check ? `Check: ${check}` : 'Check command (none found)', value: runs.check,
    oninput: (e) => { runs.check = e.target.value; },
  });
  const result = !going && runs.result
    ? h('div', { class: 'app-result', 'data-status': runs.result.ok ? 'ok' : 'error' },
      h('span', { class: 'ui-status' }, icon(runs.result.ok ? 'ok' : 'person'), runs.result.ok ? 'Done' : (runs.result.label || 'Needs you')),
      h('span', {}, runs.result.text),
      runs.result.details ? h('details', { class: 'app-raw' }, h('summary', {}, runs.result.label ? 'What the agent said' : 'Details'), h('pre', {}, runs.result.details)) : null)
    : null;
  return h('div', { class: 'ui-card app-runbox' },
    h('label', { class: 'ui-label', for: 'run-request' }, 'Start a run'),
    h('div', { class: 'app-runrow' }, input, start),
    h('details', { class: 'app-more' }, h('summary', {}, 'Choose the check'), checkIn),
    h('div', { id: 'run-live', class: 'app-live', hidden: true }),
    result);
}

function callDetails(r) {
  const did = Object.entries(r.tool_counts || {}).map(([n, c]) => `${DID[n] || n} (${c})`);
  const denied = (r.permission_denials || []).length;
  const lines = [
    r.label ? h('p', {}, `Task: ${r.label}`) : null,
    r.guard_tripped ? h('p', {}, `A guard stopped it: ${r.guard_tripped}`) : r.is_error ? h('p', {}, 'It ended with an error.') : null,
    did.length ? h('p', {}, `What it did: ${did.join(', ')}`) : runsKind(r) === 'done' ? h('p', {}, 'It answered without using a tool.') : null,
    r.num_turns > 1 ? h('p', {}, `${r.num_turns} steps`) : null,
    denied ? h('p', {}, denied === 1 ? '1 thing it was not allowed to do' : `${denied} things it was not allowed to do`) : null,
    h('p', { class: 'ui-secondary' }, `${modelName(runs.path, r.model, r.backend)} · ${r.input_tokens} in, ${r.output_tokens} out, ${r.cache_read_tokens} read from cache`),
  ];
  const raw = h('details', { class: 'app-raw' }, h('summary', {}, 'Details'));
  let loaded = false;
  raw.addEventListener('toggle', async () => {
    if (!raw.open || loaded || !r.transcript) return;
    loaded = true;
    const pre = h('pre', {}, 'Loading…');
    raw.append(pre);
    try {
      const rec = await rpc.call('run.record', { path: runs.path, ts: r.ts, session_id: r.session_id });
      pre.textContent = rec.text + (rec.cut ? '\n… the rest is too long to show here.' : '');
    } catch (e) {
      loaded = false;
      pre.textContent = e.type === 'not_found' ? 'The record of this call is gone.' : "The record couldn't be read.";
    }
  });
  if (r.transcript) lines.push(raw);
  return lines;
}

function callRow(i) {
  const r = runs.records[i];
  const earlier = runs.earlier[i];
  const kind = runsKind(r);
  const st = RUN_STATE[kind];
  const task = r.label || (r.agent === 'run' ? 'Run' : r.agent ? r.agent : 'Chat answer');
  const lines = callDetails(r);
  if (earlier) for (const index of earlier.calls) {
    const old = runs.records[index];
    lines.push(h('p', { class: 'ui-secondary ui-num' }, `${whenText(old.ts)} · ${took(old.duration_ms)} · ${usd(old.cost_usd)}`), ...callDetails(old));
  }
  const d = h('details', { class: 'app-run', 'data-status': st.status },
    h('summary', {},
      h('span', { class: 'ui-status' }, icon(st.icon), st.word),
      h('span', { class: 'app-run-main' }, h('span', { class: 'app-run-task' }, task),
        h('span', { class: 'app-run-when ui-num' }, `${whenText(r.ts)} · ${took(r.duration_ms)}`),
        earlier ? h('span', { class: 'app-run-when' }, earlier.label) : null),
      h('span', { class: 'app-run-cost ui-num' }, usd(r.cost_usd))),
    h('div', { class: 'app-run-body' }, lines));
  d.open = kind === 'failed';
  return d;
}

function renderRuns() {
  const view = $('#view-runs');
  if (!app.project) return noProject('runs', 'its runs');
  const hadFocus = $('#run-request') === document.activeElement;
  const calls = runs.records.length;
  const resolved = new Set(Object.values(runs.earlier).flatMap((e) => e.calls));
  const failedCall = (i) => runsKind(runs.records[i]) === 'failed';
  const rows = runs.records.map((_, i) => i).filter((i) => !resolved.has(i))
    .sort((a, b) => failedCall(b) - failedCall(a) || runs.records[b].ts.localeCompare(runs.records[a].ts) || b - a);
  const failed = rows.filter(failedCall).length;
  let list;
  if (!runs.loaded) list = h('div', {}, h('div', { class: 'ui-skeleton' }), h('div', { class: 'ui-skeleton' }));
  else if (runs.error) list = errorBox(runs.error);
  else if (!rows.length) {
    list = (runs.state && runs.state.needs_you) ? null : h('div', { class: 'ui-state' }, h('div', { class: 'ui-state-icon' }, icon('runs')),
      h('h3', {}, 'Nothing has run yet'), h('p', {}, 'Every call to the assistant shows up here with what it cost.'));
  } else {
    const more = rows.length - runs.shown;
    list = h('div', { class: 'app-runs' },
      h('div', { class: 'app-total ui-num' }, `Total ${usd(spentSoFar())} · ${calls} call${calls === 1 ? '' : 's'}${failed ? ` · ${failed} failed` : ''}`),
      rows.slice(0, runs.shown).map(callRow),
      more > 0 ? h('button', { class: 'ui-btn', type: 'button', onclick: () => { runs.shown += 25; renderRuns(); } }, `Show older (${more} more)`) : null);
  }
  setKids(view, h('div', { class: 'app-page' }, commitFirstCard('runs'), needsYouCard(), runBox(), list));
  renderRunning();
  const ta = $('#run-request');
  if (ta && ta.value) { ta.style.height = 'auto'; ta.style.height = Math.min(ta.scrollHeight + 2, 160) + 'px'; }
  if (hadFocus && ta) { ta.focus(); ta.setSelectionRange(ta.value.length, ta.value.length); }
}

// ------------------------------------------------------------------ settings
const settings = { path: null, data: null, checkup: null, selftest: null, open: {}, draft: {}, errors: {}, failed: false };
const LISTS = {
  memory: { title: 'Rules', short: 'Rules we keep', none: 'No rules yet.', add: 'Add a rule' },
  mcp: { title: 'MCP servers', short: 'MCP servers', none: 'No MCP servers yet.', add: 'Add an MCP server' },
  agents: { title: 'Subagents', short: 'Subagents', none: 'No subagents yet.', add: 'Add a subagent' },
  skills: { title: 'Your skills', short: 'Skills', none: 'No skills yet.', add: 'Add a skill' },
  extensions: { title: 'Extensions', short: 'Extensions', none: 'No extensions yet.', add: 'Add an extension' },
};
const SETTING_HELP = {
  memory: 'Short rules Claude gets with every chat and run in this project, such as "we use tabs". Nothing is added unless you say so.',
  mcp: 'MCP servers give Claude extra tools, such as files or databases. Each one is a program or a web address.',
  agents: 'Subagents are helpers with their own instructions, for jobs like reviewing or exploring.',
  skills: 'Written know-how Claude loads only when a task needs it.',
  extensions: 'Extensions are small programs that add commands to Prism.',
};
const CHECK_LEVEL = {
  problem: { word: 'Needs you', icon: 'error', status: 'error' },
  warn: { word: 'Note', icon: 'info', status: 'waiting' },
  ok: { word: 'OK', icon: 'ok', status: 'ok' },
};

async function openSettings() {
  renderSettings();
  if (rpc.up) await Promise.all([loadSettings(), loadRemote(), loadNotif(), loadFallback(), loadModelServers(), loadDocModels()]);
}
// Reads overlap (opening Settings, Check again, a reconnect): only the newest one counts, so an
// answer from before an install never stands for a check made after it.
let settingsRead = 0;
async function loadSettings() {
  if (!app.project) return;
  const path = app.project;
  const read = ++settingsRead;
  if (settings.path !== path) Object.assign(settings, { path, data: null, checkup: null, selftest: null, draft: {}, errors: {}, failed: false });
  try {
    const [d, c, m] = await Promise.all([rpc.call('settings.get', { path }), rpc.call('checkup', { path, model: (path === chat.path ? pick() : pick(path)).model }), rpc.call('chat.choices', { path })]);
    if (path !== app.project || read !== settingsRead) return;
    for (const line of c.lines) {
      const tool = chatWords.install.tools.find(t => line.fix?.id === 'install_' + t.key);
      if (tool) line.text = installIssue(tool, m);
    }
    settings.data = d; settings.checkup = c.lines; settings.choices = m; settings.failed = false;
    // Settings has the short list. Don't replace the models chat has discovered.
    if (path === chat.path && chat.el?.querySelector('.app-install')) {
      models.path = null;
      models.choices = m;
      refreshInstallCard(m);
    }
  } catch (e) {
    if (e.link || read !== settingsRead) return;
    settings.failed = e.type === 'not_initialised' ? 'setup' : "The settings couldn't be read.";
  }
  if (app.tab === 'settings') renderSettings();
  if (!settings.failed) return settings.checkup;
}
// Make a change on the computer that holds the project, then read everything again.
async function change(call, okText, failText, key) {
  try {
    const r = await call();
    toast(okText || (r && r.message) || 'Saved');
    settings.errors[key] = null;
    await loadSettings();
    return true;
  } catch (e) {
    if (e.link) { toast('Reconnecting. Try again in a moment.'); return false; }
    settings.errors[key] = { text: failText, details: e.message };
    renderSettings();
    return false;
  }
}

// The phone's status bar area takes the page's own background (theme-color), read from the page
// as drawn, never a fixed colour that can drift from the theme.
function syncThemeColor() {
  const c = getComputedStyle(document.body).backgroundColor;
  const m = c.match(/\d+(\.\d+)?/g);
  if (!m || m.length < 3) return;
  const hex = '#' + m.slice(0, 3).map((x) => Math.round(Number(x)).toString(16).padStart(2, '0')).join('').toUpperCase();
  for (const t of document.querySelectorAll('meta[name=theme-color]')) t.content = hex;
}
function themeSetting() {
  const cur = localStorage.getItem('prism.theme') || 'system';
  const pick = (t) => {
    if (t === 'system') { localStorage.removeItem('prism.theme'); delete document.documentElement.dataset.theme; }
    else { localStorage.setItem('prism.theme', t); document.documentElement.dataset.theme = t; }
    syncThemeColor();
    renderSettings();
  };
  return h('div', { class: 'app-setting' }, h('span', { class: 'ui-label', id: 'theme-label' }, 'Theme'),
    h('div', { class: 'app-segment', role: 'group', 'aria-labelledby': 'theme-label' },
      [['system', 'System'], ['light', 'Light'], ['dark', 'Dark']].map(([t, label]) =>
        h('button', { class: 'ui-btn', type: 'button', 'aria-pressed': String(cur === t), onclick: () => pick(t) }, label))));
}

function checkupSection() {
  const order = ['problem', 'warn', 'ok'];
  const lines = (settings.checkup || []).slice().sort((a, b) => order.indexOf(a.level) - order.indexOf(b.level));
  const bad = lines.filter((l) => l.level !== 'ok').length;
  const draft = settings.draft;
  const run = (call, okText, failText) => change(call, okText, failText, 'checkup');
  const fix = (l) => {
    if (!l.fix) return null;
    const tool = chatWords.install.tools.find(t => l.fix.id === 'install_' + t.key);
    if (tool) return installLink(tool, l.fix.label);
    switch (l.fix.id) {
      case 'set_up_folder':
        return h('button', { class: 'ui-btn', type: 'button', onclick: () => run(() => rpc.call('init', { path: settings.path }), 'Folder set up', "The folder couldn't be set up.") }, l.fix.label);
      case 'sandbox_on':
        return h('button', { class: 'ui-btn', type: 'button', onclick: () => run(() => rpc.call('settings.set', { path: settings.path, key: 'sandbox', value: true }), 'Commands now run in a sandbox', "The sandbox setting couldn't be saved.") }, l.fix.label);
      case 'set_check': {
        const save = () => {
          const cmd = (draft.check || '').trim();
          if (!cmd) { toast('Type the command that checks your project, then Set a check.'); return; }
          draft.check = '';
          run(() => rpc.call('settings.set', { path: settings.path, key: 'check', value: cmd }), 'Check saved', "That check couldn't be saved.");
        };
        const input = h('input', {
          class: 'ui-input', type: 'text', 'aria-label': 'Check command', placeholder: 'For example: npm test', value: draft.check || '',
          oninput: (e) => { draft.check = e.target.value; },
          onkeydown: (e) => { if (e.key === 'Enter') { e.preventDefault(); save(); } },
        });
        return h('div', { class: 'app-fixrow' }, input, h('button', { class: 'ui-btn', type: 'button', onclick: save }, l.fix.label));
      }
      case 'sandbox_test':
        return h('button', {
          class: 'ui-btn', type: 'button', disabled: settings.selftest === 'running',
          onclick: async () => {
            settings.selftest = 'running'; renderSettings();
            try { settings.selftest = (await rpc.call('checkup.selftest', { path: settings.path })).lines; }
            catch (e) { settings.selftest = e.link ? null : [{ level: 'problem', text: "The sandbox couldn't be tried." }]; }
            renderSettings();
          },
        }, l.fix.label);
      case 'sign_in':
        return h('span', { class: 'ui-secondary' }, 'Sign in on the computer that runs Prism, then check again.');
      default:
        return null;
    }
  };
  const test = (l) => {
    if (!l.fix || l.fix.id !== 'sandbox_test' || !settings.selftest) return null;
    if (settings.selftest === 'running') return h('span', { class: 'ui-secondary' }, 'Trying the sandbox (the first time takes up to a minute)');
    return h('div', { class: 'app-selftest' }, settings.selftest.map((s) => h('div', { class: 'app-check', 'data-status': s.level === 'ok' ? 'ok' : 'error' },
      h('span', { class: 'ui-status' }, icon(s.level === 'ok' ? 'ok' : 'error'), s.level === 'ok' ? 'OK' : 'Failed'),
      h('span', { class: 'app-check-text' }, s.text))));
  };
  const row = (l) => {
    const st = CHECK_LEVEL[l.level] || CHECK_LEVEL.warn;
    return h('div', { class: 'app-check', 'data-status': st.status },
      h('span', { class: 'ui-status' }, icon(st.icon), st.word),
      h('span', { class: 'app-check-text' }, l.text), fix(l), test(l));
  };
  return section('checkup', 'Check setup', bad ? `${bad} to look at` : 'All good', settings.open.checkup ?? bad > 0,
    [h('p', { class: 'ui-secondary' }, 'What works on this computer and in this folder, and the one thing to do about each problem.'),
      settings.errors.checkup ? errorBox(settings.errors.checkup.text, settings.errors.checkup.details) : null,
      ...lines.map(row),
      lines.some(l => l.fix?.id.startsWith('install_')) ? h('button', {
        class: 'ui-btn app-again', type: 'button', onclick: async () => {
          const checked = await loadSettings();
          const missing = checked?.find(l => l.fix?.id.startsWith('install_'));
          if (missing && app.tab === 'settings') toast(missing.text + ' ' + chatWords.install.restart, 'app-toast-setup');
        },
      }, chatWords.install.again) : null]);
}

// The effort a model takes nearest to `effort` (the same, or the closest level), or null when it
// is unset or the model takes none. A model whose thinking is only on or off takes any level
// but Off as On, as the call sends it (`settings::Levels::to_send`).
function nearestEffort(effort, levels, onOff) {
  if (!effort || !levels.length || levels.includes(effort)) return levels.length ? effort || null : null;
  if (onOff) return levels.find((l) => (l === 'off') === (effort === 'off' || effort === 'none')) || null;
  const order = Object.keys(EFFORT).filter((k) => k);
  const at = order.indexOf(effort);
  return levels.slice().sort((a, b) => Math.abs(order.indexOf(a) - at) - Math.abs(order.indexOf(b) - at))[0];
}

// Model sizes: the models Auto and runs choose from, smallest first; a failed check moves up one.
function sizesSection() {
  if (settings.choices?.harnesses?.length === 0) return null;
  const route = (settings.data.config && settings.data.config.route) || {};
  const c = settings.choices || { models: [] };
  const models = c.models.filter((m) => m.value !== 'auto');
  c.browsing ||= {};
  const set = (key, value, ok) => change(() => rpc.call('settings.set', { path: settings.path, key, value }), ok, "That setting couldn't be saved.", 'sizes');
  const row = (size, word, optional) => {
    const now = route[size] || '';
    const m = models.find((x) => x.value === now);
    const harness = c.browsing[size] || activeHarness(c, now);
    const options = models.filter((x) => !c.harnesses || x.harness === harness);
    const levels = m && (!harness || m.harness === harness) ? m.efforts : [];
    const effort = route[`effort_${size}`] || '';
    const pickModel = h('select', {
      class: 'ui-input', 'aria-label': `${word} model`,
      onchange: async (e) => {
        const next = models.find((x) => x.value === e.target.value);
        if (!(await set(`route.${size}`, e.target.value, `${word}: ${next ? next.name || next.label : 'nothing more'}`))) return;
        // Keep the effort to what the new model takes.
        const lv = next ? next.efforts : [];
        const fit = nearestEffort(effort, lv, next && next.on_off);
        if (effort && fit !== effort) {
          await set(`route.effort_${size}`, fit || '', fit ? `${next.name || next.label} doesn't take ${EFFORT[effort] || effort}; effort is now ${EFFORT[fit]}.` : `${next ? next.name || next.label : 'It'} sets its own thinking, so effort is left to it.`);
        }
      },
    }, optional ? h('option', { value: '', selected: !now }, 'Nothing more') : null,
    options.map((x) => h('option', { value: x.value, selected: x.value === now }, pickWords(x))),
    now && !options.includes(m) ? h('option', { value: now, selected: true, disabled: true }, 'Choose a model') : null);
    const pickEffort = levels.length ? h('select', {
      class: 'ui-input', 'aria-label': `${word} effort`,
      onchange: (e) => set(`route.effort_${size}`, e.target.value, `${word} effort: ${EFFORT[e.target.value] || e.target.value}`),
    }, ['', ...levels].map((l) => h('option', { value: l, selected: l === effort }, effortWord(m, l)))) : null;
    return h('div', { class: 'app-size' }, h('span', { class: 'ui-label' }, word),
      harnessPicker(c, settings.path, harness, word + ' harness', (key) => { if (key) c.browsing[size] = key; renderSettings(true); }),
      pickModel, pickEffort);
  };
  const name = (size) => { const m = models.find((x) => x.value === route[size]); return m ? pickWords(m) : route[size] || ''; };
  return section('sizes', 'Model sizes', [name('small'), name('medium'), name('large')].filter(Boolean).join(' · '), settings.open.sizes ?? false,
    [h('p', { class: 'ui-secondary' }, 'Auto and runs start on the smallest size that fits. A failed check moves a run up one size.'),
      settings.errors.sizes ? errorBox(settings.errors.sizes.text, settings.errors.sizes.details) : null,
      row('small', 'Small'), row('medium', 'Medium'), row('large', 'Large', true)]);
}

// Settings > Models: which models the picker shows (one switch each), what Auto may route to and
// what it may spend a day on models the picker leaves out. Your own settings, for every project.
function modelsSection() {
  const c = settings.choices || {};
  if (c.harnesses?.length === 0) {
    const guide = chatWords.install;
    return section('models', 'Models', '', settings.open.models ?? false, [
      h('strong', {}, guide.start),
      ...guide.tools.map(t => h('div', { class: 'app-install' }, installLink(t), h('span', { class: 'ui-secondary' }, t.about))),
      checkSetupButton(),
      ...modelServerBlock()]);
  }
  const rowsOf = (c.models || []).filter((m) => m.value !== 'auto');
  const hidden = c.hidden || [];
  // The picker reads the lists again when it opens next (every project's: these are your own settings).
  const set = (key, value, ok) => change(async () => { const r = await rpc.call('settings.set', { path: settings.path, key, value }); models.path = null; models.byPath.clear(); return r; }, ok, "That setting couldn't be saved.", 'models');
  const named = (v) => { const m = rowsOf.find((x) => x.value === v); return m ? pickWords(m) : v; };
  const rows = rowsOf.map((m) => {
    const on = m.pick !== false;
    const where = m.auto != null ? `Auto step ${m.auto + 1}` : 'Auto does not use it';
    return h('div', { class: 'app-item', 'data-model-row': m.value },
      h('div', { class: 'app-item-main' }, h('span', { class: 'app-item-name' }, pickWords(m)), h('span', { class: 'app-item-detail' }, on ? where : `${where} · only through Auto's cost card`)),
      h('button', {
        class: 'ui-btn', type: 'button', 'aria-pressed': String(on), 'data-model-visible': m.value, 'aria-label': `Show ${pickWords(m)} in the picker`,
        onclick: () => {
          const next = on ? [...hidden, m.value] : hidden.filter((x) => x !== m.value);
          set('route.hidden', next, on ? `${pickWords(m)} is hidden from the picker.` : `${pickWords(m)} is shown in the picker.`);
        },
      }, on ? 'Shown' : 'Hidden'));
  });
  const listField = (id, label, now, help) => h('div', { class: 'ui-field' },
    h('label', { for: `f-route-${id}` }, label),
    h('input', { class: 'ui-input', id: `f-route-${id}`, type: 'text', value: now.join(', '), placeholder: help, 'data-route': id,
      onchange: (e) => set(`route.${id}`, e.target.value.split(/[ ,]+/).filter(Boolean), 'Saved in your own settings.') }));
  const cap = h('div', { class: 'ui-field' },
    h('label', { for: 'f-route-cap' }, 'Daily spend above the picker (US dollars)'),
    h('input', { class: 'ui-input', id: 'f-route-cap', type: 'number', min: '0', step: '0.5', value: String(c.above_pick_usd_per_day ?? 2), 'data-route': 'cap',
      onchange: (e) => set('route.above_pick_usd_per_day', Number(e.target.value), 'Saved in your own settings.') }),
    h('span', { class: 'ui-secondary' }, `Spent today: ${usd(c.spent_above_pick_today || 0)}`));
  return section('models', 'Models', `Auto: ${(c.auto || []).map(named).join(' → ')}`, settings.open.models ?? false, [
    h('p', { class: 'ui-secondary' }, 'Shown: the models the picker offers. Auto may still propose a hidden model, always with a card that says what it costs, up to the daily amount below. Your own settings, for every project.'),
    settings.errors.models ? errorBox(settings.errors.models.text, settings.errors.models.details) : null,
    h('div', { class: 'app-items', 'data-models': 'visibility' }, rows),
    ...modelServerBlock(),
    listField('auto', 'Auto may use, cheapest first', c.auto || [], 'empty: the sizes above'),
    listField('pick', 'The picker offers only', c.pick || [], 'empty: every model shown above'),
    cap]);
}

// Settings > Models > Model servers: an open-weights model reached through Claude Code (a server
// that speaks /v1/messages) or pi (an OpenAI-style /v1 server). Saved in your own settings file;
// an API key is set-only and never shown back.
const ms = { data: null, failed: false, form: null, busy: '', result: null, error: null };
const msBlank = () => ({ edit: false, name: '', harness: 'claude', address: '', model: '', context: '', one: true, key: '', hasKey: false, clearKey: false, models: [], ctxFromServer: false });
async function loadModelServers() {
  try { ms.data = await rpc.call('modelserver.get', {}); ms.failed = false; } catch (e) { if (e.link) return; ms.failed = true; }
  if (app.tab === 'settings') renderSettings();
}
function msBody(f, extra) {
  return { harness: f.harness, address: f.address, model: f.model, name: f.edit ? f.name : undefined, key: f.key, clear_key: f.clearKey, ...extra };
}
// The result of a test, one plain line each; what it learned fills the form (the models it lists,
// its context size when the person has not typed one).
function msTook(f, p) {
  ms.result = p;
  f.models = p.models || [];
  if (f.models.length && (!f.model || !f.models.includes(f.model)) && !f.model) f.model = f.models[0];
  if (p.context_window && (!f.context || f.ctxFromServer)) { f.context = String(p.context_window); f.ctxFromServer = true; }
}
async function msTest() {
  const f = ms.form;
  if (!f.address.trim()) { ms.error = 'Type the server address first.'; renderSettings(true); return; }
  ms.busy = 'test'; ms.error = null; renderSettings(true);
  try { msTook(f, await rpc.call('modelserver.test', msBody(f))); } catch (e) { if (e.link) toast('Reconnecting. Try again in a moment.'); else ms.error = "The test couldn't run."; }
  ms.busy = ''; renderSettings(true);
}
async function msSave(force) {
  const f = ms.form;
  const need = !f.name.trim() ? 'Give the model a name.' : !f.address.trim() ? 'Type the server address.' : !f.model.trim() ? 'Pick or type the model id.'
    : !(Number(f.context) > 0) ? "Type the model's context window in tokens (for example 131072)." : '';
  if (need) { ms.error = need; renderSettings(true); return; }
  ms.busy = 'save'; ms.error = null; renderSettings(true);
  try {
    const r = await rpc.call('modelserver.save', msBody(f, { name: f.name.trim(), context_window: Number(f.context), one_at_a_time: f.one, replace: f.edit, force: !!force }));
    if (r.saved) {
      toast(r.message || 'Saved');
      ms.form = null; ms.result = null;
      models.path = null; models.byPath.clear();
      await Promise.all([loadSettings(), loadModelServers(), loadFallback()]);
    } else { msTook(f, r.probe); ms.result.refused = true; }
  } catch (e) { if (e.link) toast('Reconnecting. Try again in a moment.'); else ms.error = e.message || "That server couldn't be saved."; }
  ms.busy = ''; renderSettings(true);
}
async function msRemove(row) {
  if (!(await confirmIt(`Remove ${row.name}?`, `${row.name} is removed from your settings, the picker and the fallback list${row.has_key ? ', and its saved key is deleted' : ''}. The server itself is not touched.`, 'Remove'))) return;
  try {
    toast((await rpc.call('modelserver.remove', { name: row.name })).message || 'Removed');
    models.path = null; models.byPath.clear();
    await Promise.all([loadSettings(), loadModelServers(), loadFallback()]);
  } catch (e) { if (!e.link) { ms.error = e.message; renderSettings(true); } }
}
function modelServerBlock() {
  if (ms.failed) return [errorBox("The model servers couldn't be read.")];
  if (!ms.data) return [h('div', { class: 'ui-skeleton' })];
  const d = ms.data;
  const hv = (k) => d.harnesses.find((x) => x.key === k) || d.harnesses[0];
  const rows = d.servers.map((r) => h('div', { class: 'app-item', 'data-ms-row': r.name },
    h('div', { class: 'app-item-main' }, h('span', { class: 'app-item-name' }, r.name),
      h('span', { class: 'app-item-detail' }, `${r.model} · ${hv(r.harness).label} · ${r.context_window ? `${r.context_window} tokens` : 'context not set'}${r.one_at_a_time ? ' · one call at a time' : ''}${r.has_key ? ' · key saved' : ''}`),
      h('span', { class: 'app-item-detail' }, r.address)),
    h('button', { class: 'ui-btn', type: 'button', 'data-ms-edit': r.name, 'aria-label': `Edit ${r.name}`, onclick: () => {
      ms.result = null; ms.error = null;
      ms.form = { ...msBlank(), edit: true, name: r.name, harness: r.harness, address: r.address, model: r.model, context: r.context_window ? String(r.context_window) : '', one: r.one_at_a_time, hasKey: r.has_key };
      renderSettings(true);
    } }, 'Edit'),
    h('button', { class: 'ui-btn ui-btn-quiet', type: 'button', 'data-ms-remove': r.name, 'aria-label': `Remove ${r.name}`, onclick: () => msRemove(r) }, 'Remove')));
  const out = [h('div', { class: 'app-sub' }, 'Model servers'),
    h('p', { class: 'ui-secondary' }, 'Run an open-weights model: give Prism a server and the harness that talks to it. Claude Code needs an Anthropic-style /v1/messages server; pi takes an OpenAI-style /v1 server. Antigravity (agy) is not offered: it only talks to Google’s models. Your own settings, for every project.'),
    rows.length ? h('div', { class: 'app-items', 'data-ms': 'list' }, rows) : h('span', { class: 'ui-secondary' }, 'No model servers yet.')];
  const f = ms.form;
  if (!f) {
    out.push(h('div', { class: 'app-actions' }, h('button', { class: 'ui-btn', type: 'button', 'data-ms-add': '1', onclick: () => { ms.form = msBlank(); ms.result = null; ms.error = null; renderSettings(true); } }, 'Add a model server')));
    return out;
  }
  const field = (id, label, input, help) => h('div', { class: 'ui-field' }, h('label', { for: `f-ms-${id}` }, label), input, help ? h('span', { class: 'ui-secondary' }, help) : null);
  const text = (id, key, o) => h('input', { class: 'ui-input', id: `f-ms-${id}`, 'data-ms': id, type: 'text', value: f[key], autocomplete: 'off', autocapitalize: 'off', spellcheck: 'false', ...o,
    oninput: (e) => { f.dirty = true; f[key] = e.target.value; if (key === 'context') f.ctxFromServer = false; } });
  const hsel = h('select', { class: 'ui-select', id: 'f-ms-harness', 'data-ms': 'harness', onchange: (e) => { f.dirty = true; f.harness = e.target.value; ms.result = null; f.models = []; renderSettings(true); } },
    d.harnesses.map((x) => h('option', { value: x.key, selected: x.key === f.harness }, `${x.label}${x.installed ? '' : ' (not installed)'}`)));
  const modelInput = f.models.length
    ? h('select', { class: 'ui-select', id: 'f-ms-model', 'data-ms': 'model', onchange: (e) => { f.dirty = true; f.model = e.target.value; } },
      [...new Set([...(f.model && !f.models.includes(f.model) ? [f.model] : []), ...f.models])].map((m) => h('option', { value: m, selected: m === f.model }, m)))
    : text('model', 'model', { placeholder: 'the model id the server knows' });
  const keyInput = h('input', { class: 'ui-input', id: 'f-ms-key', 'data-ms': 'key', type: 'password', autocomplete: 'new-password', value: f.key,
    placeholder: f.hasKey && !f.clearKey ? 'A key is saved. Type a new one to replace it.' : 'Only if the server asks for one', oninput: (e) => { f.dirty = true; f.key = e.target.value; } });
  const res = ms.result;
  const form = h('form', { class: 'ui-form', 'data-ms': 'form', onsubmit: (e) => { e.preventDefault(); msSave(false); } },
    field('name', 'Name', text('name', 'name', f.edit ? { disabled: true } : { placeholder: 'qwen-open' }), f.edit ? '' : 'Letters, numbers, - and _. Shown in the picker.'),
    field('harness', 'Harness', hsel, `${hv(f.harness).label} needs ${hv(f.harness).api}.`),
    field('address', 'Server address', text('address', 'address', { placeholder: hv(f.harness).example, inputmode: 'url' })),
    h('div', { class: 'app-actions' }, h('button', { class: 'ui-btn', type: 'button', 'data-ms-test': '1', disabled: !!ms.busy, onclick: msTest }, ms.busy === 'test' ? 'Testing…' : 'Test the server')),
    field('model', 'Model', modelInput, f.models.length ? 'The models the server lists.' : 'Test the server to see the models it lists, or type the id.'),
    field('context', 'Context window (tokens)', text('context', 'context', { inputmode: 'numeric', placeholder: 'for example 131072' }), f.ctxFromServer ? 'Taken from the server. Change it if it is wrong.' : 'The server did not say, or you have not tested yet: type it.'),
    h('label', { class: 'app-switch' }, h('input', { type: 'checkbox', role: 'switch', 'data-ms': 'one', checked: f.one, 'aria-label': 'One call at a time', onchange: (e) => { f.dirty = true; f.one = e.target.checked; } }),
      h('span', { class: 'app-switch-main' }, h('span', { class: 'app-item-name' }, 'One call at a time'), h('span', { class: 'app-item-detail' }, 'For a server with a single slot: chats and runs take turns instead of failing.'))),
    field('key', 'API key (optional)', keyInput, 'Kept in a private file beside your settings. It is never shown again.'),
    f.hasKey ? h('label', { class: 'app-switch' }, h('input', { type: 'checkbox', role: 'switch', 'data-ms': 'clearkey', checked: f.clearKey, 'aria-label': 'Remove the saved key', onchange: (e) => { f.clearKey = e.target.checked; renderSettings(true); } }),
      h('span', { class: 'app-switch-main' }, h('span', { class: 'app-item-name' }, 'Remove the saved key'))) : null,
    ms.error ? errorBox(ms.error) : null,
    res ? h('div', { class: `app-note${res.ok ? '' : ' error'}`, 'data-ms': 'result', role: 'status' }, res.lines.map((l) => h('div', {}, l))) : null,
    h('div', { class: 'app-actions' },
      h('button', { class: 'ui-btn ui-btn-primary', type: 'submit', 'data-ms-save': '1', disabled: !!ms.busy }, ms.busy === 'save' ? 'Testing and saving…' : f.edit ? 'Save changes' : 'Save'),
      res && res.refused ? h('button', { class: 'ui-btn', type: 'button', 'data-ms-force': '1', disabled: !!ms.busy, onclick: () => msSave(true) }, 'Save anyway') : null,
      h('button', { class: 'ui-btn ui-btn-quiet', type: 'button', onclick: () => { ms.form = null; ms.result = null; ms.error = null; renderSettings(true); } }, 'Cancel')));
  out.push(h('h3', { class: 'app-sub' }, f.edit ? `Edit ${f.name}` : 'Add a model server'), form);
  return out;
}
function modelServersOnly() {
  const n = ms.data ? ms.data.servers.length : 0;
  return section('models', 'Models', n ? `${n} model server${n === 1 ? '' : 's'}` : '', settings.open.models ?? false, modelServerBlock());
}

// Settings > Harness updates: whether Claude Code, pi or Antigravity is out of date, from their
// own version signals, and a button that runs their own update command (never on its own).
const updates = { data: null, checking: false, running: null, error: null };
async function checkUpdates() {
  updates.checking = true; renderSettings();
  try { updates.data = (await rpc.call('updates.check', {})).harnesses; updates.error = null; } catch (e) { if (!e.link) updates.error = "The versions couldn't be checked."; }
  updates.checking = false;
  if (app.tab === 'settings') renderSettings();
}
async function runUpdate(x) {
  if (!(await confirmIt(`Update ${x.name}?`, `Prism runs ${x.command.join(' ')} on the computer that holds the project. If it needs more rights than you have, it stops and says so.`, 'Update'))) return;
  updates.running = x.key; renderSettings();
  try {
    const r = await rpc.call('updates.run', { key: x.key });
    toast(r.ok ? `${x.name} is updated.` : `${x.name} couldn't be updated.`);
    if (!r.ok) updates.error = `${x.name} couldn't be updated: ${r.output}`;
  } catch (e) { if (!e.link) updates.error = `${x.name} couldn't be updated.`; }
  updates.running = null;
  await checkUpdates();
}
function updatesSection() {
  const d = updates.data;
  const outdated = (d || []).filter((x) => x.outdated);
  const body = [h('p', { class: 'ui-secondary' }, 'Claude Code and pi say which version is newest; Antigravity only checks while it updates, so its button always runs its own update.')];
  if (updates.error) body.push(errorBox(updates.error));
  if (d) {
    body.push(h('div', { class: 'app-items', 'data-updates': 'list' }, d.map((x) => h('div', { class: 'app-item', 'data-update-key': x.key },
      h('div', { class: 'app-item-main' }, h('span', { class: 'app-item-name' }, x.name),
        h('span', { class: 'app-item-detail' }, !x.installed ? 'Not installed' : x.latest ? (x.outdated ? `${x.installed} → ${x.latest} available` : `${x.installed}, up to date`) : `${x.installed} (no version signal)`)),
      x.installed && (x.outdated || !x.latest) ? h('button', { class: 'ui-btn', type: 'button', disabled: !!updates.running, onclick: () => runUpdate(x) }, updates.running === x.key ? 'Updating…' : 'Update') : null))));
  }
  body.push(h('div', { class: 'app-actions' }, h('button', { class: 'ui-btn', type: 'button', disabled: updates.checking, 'data-updates': 'check', onclick: checkUpdates }, updates.checking ? 'Checking…' : 'Check for updates')));
  return section('updates', 'Harness updates', d ? (outdated.length ? `${outdated.length} out of date` : 'Checked') : '', settings.open.updates ?? false, body);
}

// Settings > Document models: the models that read scanned pages, page layout and tables, on the
// computer that holds the projects. Each role shows default or custom, present or missing, and its
// size; a missing one is downloaded only when the person presses Download (never on its own).
const docm = { data: null, failed: false, busy: false, error: null, editing: null, draft: '', timer: 0 };
const MB = (n) => n >= 1e9 ? `${(n / 1e9).toFixed(1)} GB` : `${Math.max(1, Math.round(n / 1e6))} MB`;
async function loadDocModels() {
  try { docm.data = await rpc.call('docmodels.get', {}); docm.failed = false; } catch (e) { if (e.link) return; docm.failed = true; }
  clearTimeout(docm.timer);
  // While a download runs, follow it once a second.
  if (docm.data?.download?.running) docm.timer = setTimeout(() => { if (app.tab === 'settings') loadDocModels(); }, 1000);
  if (app.tab === 'settings') renderSettings();
}
async function docmDo(method, params, failText) {
  docm.busy = true; docm.error = null; renderSettings();
  try { const r = await rpc.call(method, params); if (r.message) toast(r.message); }
  catch (e) { if (!e.link) docm.error = { text: failText, details: e.message }; }
  docm.busy = false;
  await loadDocModels();
}
function docModelsSection() {
  const d = docm.data;
  if (docm.failed) return section('docmodels', 'Document models', '', settings.open.docmodels ?? false, [errorBox("The document models couldn't be read.")]);
  // Not 'docmodels' yet: the closed placeholder must not decide whether the loaded section opens.
  if (!d) return section('docmodels-wait', 'Document models', '', false, [h('div', { class: 'ui-skeleton' })]);
  const dl = d.download || {};
  const missing = d.roles.filter((r) => r.from === 'missing').length;
  const body = [h('p', { class: 'ui-secondary' }, 'The models that read scanned pages, page layout and tables in attached documents, on the computer that holds your projects. Prism downloads them only when you press Download.')];
  if (docm.error) body.push(errorBox(docm.error.text, docm.error.details));
  if (dl.running) {
    const who = d.roles.find((r) => r.role === dl.role);
    body.push(h('div', { class: 'app-check', 'data-status': 'running', 'data-docm': 'progress' },
      h('span', { class: 'app-check-text' }, `Downloading ${who ? who.name : 'models'}: ${MB(dl.done)}${dl.total ? ` of ${MB(dl.total)}` : ''}`),
      dl.total ? h('progress', { max: dl.total, value: dl.done }) : null,
      h('button', { class: 'ui-btn', type: 'button', 'data-docm': 'stop', onclick: () => docmDo('docmodels.stop', {}, "The download couldn't be stopped.") }, 'Stop')));
  } else if (dl.error) {
    body.push(h('div', { 'data-docm': 'failed' }, errorBox(dl.error)));
  }
  for (const r of d.roles) {
    const here = r.from !== 'missing';
    const status = here ? 'ok' : 'error';
    const word = { custom: 'Your model', bundled: 'Installed with Prism', downloaded: 'Downloaded', missing: 'Missing' }[r.from];
    const what = r.custom ? `Custom: ${r.custom}` : `Default: ${r.default}`;
    const editing = docm.editing === r.role;
    body.push(h('div', { class: 'app-check', 'data-status': status, 'data-docmodel': r.role },
      h('span', { class: 'app-check-text' }, h('b', {}, r.name), ` · ${word}${r.size ? ` · ${MB(r.size)}` : ''}`),
      h('span', { class: 'ui-secondary' }, `${r.purpose} ${what}`),
      r.note ? h('span', { class: 'ui-secondary', 'data-docm': 'note' }, r.note) : null,
      r.path ? h('details', {}, h('summary', {}, 'Details'), h('pre', {}, r.path)) : null,
      editing ? h('form', { class: 'app-fields', 'data-docm': 'form', onsubmit: (e) => { e.preventDefault(); docm.editing = null; docmDo('docmodels.set', { role: r.role, value: docm.draft }, "That model couldn't be saved."); } },
        h('div', { class: 'ui-field' }, h('label', { for: `docm-${r.role}` }, 'A model file on that computer, or a Hugging Face model'),
          h('input', { id: `docm-${r.role}`, class: 'ui-input', value: docm.draft, placeholder: 'hf:owner/name/model.safetensors or /path/to/file', oninput: (e) => { docm.draft = e.target.value; } }),
          h('span', { class: 'ui-secondary' }, 'A custom model is used as given, with no checksum.')),
        h('div', { class: 'app-actions' },
          h('button', { class: 'ui-btn ui-btn-primary', type: 'submit', disabled: docm.busy }, 'Save'),
          h('button', { class: 'ui-btn', type: 'button', onclick: () => { docm.editing = null; renderSettings(); } }, 'Cancel'))) : null,
      h('div', { class: 'app-actions' },
        r.downloadable ? h('button', { class: 'ui-btn', type: 'button', disabled: docm.busy || dl.running, 'data-docm': 'download',
          onclick: () => docmDo('docmodels.download', { role: r.role }, "The download couldn't start.") }, r.size ? `Download (${MB(r.size)})` : 'Download') : null,
        editing ? null : h('button', { class: 'ui-btn ui-btn-quiet', type: 'button', 'data-docm': 'custom', onclick: () => { docm.editing = r.role; docm.draft = r.custom || ''; renderSettings(); } }, 'Use my own model…'),
        r.custom ? h('button', { class: 'ui-btn ui-btn-quiet', type: 'button', 'data-docm': 'default', disabled: docm.busy,
          onclick: () => docmDo('docmodels.set', { role: r.role, value: '' }, "The default couldn't be set.") }, 'Use the default') : null)));
  }
  if (d.missing_bytes > 0 && !dl.running) {
    body.push(h('div', { class: 'app-actions' }, h('button', { class: 'ui-btn ui-btn-primary', type: 'button', 'data-docm': 'download-all', disabled: docm.busy,
      onclick: () => docmDo('docmodels.download', {}, "The download couldn't start.") }, `Download the missing models (${MB(d.missing_bytes)})`)));
  }
  const sum = dl.running ? 'Downloading' : missing ? `${missing} missing` : 'Ready';
  return section('docmodels', 'Document models', sum, settings.open.docmodels ?? (missing > 0 || !!dl.running), body);
}

function listSection(key) {
  const L = LISTS[key];
  const d = settings.data;
  const draft = settings.draft;
  const rm = (label, rmKey, okText, failText, word) => h('button', {
    class: 'ui-btn ui-btn-quiet', type: 'button', 'aria-label': `${word || 'Remove'} ${label}`,
    onclick: () => change(() => rpc.call('settings.remove', { path: settings.path, section: key, key: rmKey }), okText, failText, key),
  }, word || 'Remove');
  const row = (name, detail, action) => h('div', { class: 'app-item' },
    h('div', { class: 'app-item-main' }, h('span', { class: 'app-item-name' }, name), detail ? h('span', { class: 'app-item-detail' }, detail) : null), action);
  const field = (id, label, placeholder) => h('div', { class: 'ui-field' },
    h('label', { for: `f-${key}-${id}` }, label),
    h('input', { class: 'ui-input', id: `f-${key}-${id}`, type: 'text', placeholder, value: draft[`${key}.${id}`] || '', oninput: (e) => { draft[`${key}.${id}`] = e.target.value; } }));
  const dv = (id) => (draft[`${key}.${id}`] || '').trim();
  const add = (label, textOf, okText, failText, clear) => h('button', {
    class: 'ui-btn ui-btn-primary', type: 'button',
    onclick: async () => {
      const text = textOf();
      if (!text.replace(/[|\s]/g, '')) return;
      if (await change(() => rpc.call('settings.add', { path: settings.path, section: key, text: text.replace(/\s*\|\s*$/, '') }), okText, failText, key)) {
        for (const c of clear) delete draft[`${key}.${c}`];
        renderSettings();
      }
    },
  }, label);
  const nameFail = "couldn't be added. Use letters, numbers, - and _ in the name, and pick one that isn't taken.";
  let items; let form;
  if (key === 'memory') {
    const edit = draft['memory.edit'];
    const save = async (i, old) => {
      const text = (draft['memory.editText'] || '').trim();
      if (!text) return;
      const done = () => { delete draft['memory.edit']; delete draft['memory.editText']; };
      try {
        await rpc.call('settings.remove', { path: settings.path, section: key, key: String(i + 1) });
        try { await rpc.call('settings.add', { path: settings.path, section: key, text }); } catch (e) {
          await rpc.call('settings.add', { path: settings.path, section: key, text: old });
          throw e;
        }
        done(); toast('Rule changed'); await loadSettings();
      } catch (e) { settings.errors[key] = { text: "That rule couldn't be changed. A rule is one line, and all of them must fit in the size that is sent.", details: e.message }; renderSettings(); }
    };
    items = d.memory.map((line, i) => {
      const text = line.replace(/^- /, '');
      if (edit === i) {
        return h('div', { class: 'app-item' },
          h('input', { class: 'ui-input', type: 'text', 'aria-label': `Rule ${i + 1}`, value: draft['memory.editText'] ?? text, oninput: (e) => { draft['memory.editText'] = e.target.value; } }),
          h('button', { class: 'ui-btn ui-btn-primary', type: 'button', onclick: () => save(i, text) }, 'Save'),
          h('button', { class: 'ui-btn ui-btn-quiet', type: 'button', onclick: () => { delete draft['memory.edit']; delete draft['memory.editText']; renderSettings(); } }, 'Cancel'));
      }
      return row(text, '', h('span', {},
        h('button', { class: 'ui-btn ui-btn-quiet', type: 'button', 'aria-label': `Edit rule ${i + 1}`, onclick: () => { draft['memory.edit'] = i; draft['memory.editText'] = text; renderSettings(); } }, 'Edit'),
        rm(`rule ${i + 1}`, String(i + 1), 'Rule deleted', "That rule couldn't be deleted.", 'Delete')));
    });
    form = [field('text', 'New rule', 'For example: we use tabs, not spaces'),
      add('Keep this rule', () => dv('text'), 'Kept as a rule', "That couldn't be kept as a rule. A rule is one line, and all of them must fit in the size that is sent.", ['text'])];
  } else if (key === 'mcp') {
    items = d.mcp.map((m) => row(m.name, m.detail, rm(`MCP server ${m.name}`, m.name, `MCP server ${m.name} removed`, "That MCP server couldn't be removed.")));
    form = [field('name', 'Name', 'files'), field('cmd', 'Command or web address', 'npx my-server, or https://example.com/mcp'),
      add('Add MCP server', () => `${dv('name')} ${dv('cmd')}`, 'MCP server added', "That MCP server couldn't be added. Give a name, then a command or a web address.", ['name', 'cmd'])];
  } else if (key === 'agents') {
    items = d.agents.map((a) => row(a.name, (a.builtin ? 'Built in · ' : '') + a.description + (a.model ? ` · ${a.model}` : ''),
      a.builtin ? null : rm(`subagent ${a.name}`, a.name, `Subagent ${a.name} removed`, "That subagent couldn't be removed.")));
    form = [field('name', 'Name', 'reviewer'), field('desc', 'What it is for', 'Reviews changes for mistakes'),
      add('Add subagent', () => `${dv('name')} | ${dv('desc')}`, 'Subagent added',
        `That subagent ${nameFail}`, ['name', 'desc'])];
  } else if (key === 'skills') {
    items = d.skills.map((s) => row(s.name, s.detail, rm(`skill ${s.name}`, s.name, `Skill ${s.name} removed`, "That skill couldn't be removed.")));
    form = [field('name', 'Name', 'release-checklist'), field('desc', 'When to use it', 'Use when preparing a release'),
      add('Add skill', () => `${dv('name')} | ${dv('desc')}`, 'Skill added', `That skill ${nameFail}`, ['name', 'desc'])];
  } else {
    const word = { trusted: ['Trusted', 'ok', 'ok'], failed: ['Failed to load', 'error', 'error'], untrusted: ['Not trusted yet', 'lock', 'waiting'] };
    items = d.extensions.map((e) => {
      const w = word[e.state] || word.untrusted;
      const name = e.file.replace(/\.js$/, '');
      const el = row(name, null, rm(`extension ${name}`, name, `Extension ${name} removed`, "That extension couldn't be removed."));
      $('.app-item-main', el).append(h('span', { class: 'ui-status', 'data-status': w[2] }, icon(w[1]), w[0]));
      return el;
    });
    form = [field('name', 'Name', 'my-extension'),
      add('Add extension', () => dv('name'), 'Extension added. It is not trusted yet.', `That extension ${nameFail}`, ['name'])];
    if (d.extensions.some((e) => e.state !== 'trusted')) {
      form.push(h('p', { class: 'ui-secondary' }, 'Extensions are code that runs with your rights on the computer that runs Prism. Read and trust them in the desktop app.'));
    }
  }
  const err = settings.errors[key];
  const over = key === 'memory' && d.memory_warning;
  return section(key, L.short, String(items.length), settings.open[key] ?? false,
    [h('p', { class: 'ui-secondary' }, SETTING_HELP[key]),
      over ? h('p', { class: 'ui-status', 'data-status': 'error', role: 'status' }, icon('error'), over) : null,
      h('h3', { class: 'app-sub' }, L.title),
      items.length ? h('div', { class: 'app-items' }, items) : h('p', { class: 'ui-secondary' }, L.none),
      h('h3', { class: 'app-sub' }, L.add),
      err ? errorBox(err.text, err.details) : null,
      h('div', { class: 'ui-form' }, form)]);
}

// The keys only the user's own settings file may set (the core's protected keys).
function userLevelNote() {
  const cfg = (settings.data && settings.data.config) || {};
  const names = [];
  for (const [table, key] of [['models', 'base_url'], ['models', 'api_key_file'], ['models', 'profile'], ['backends', 'command'], ['backends', 'cli']]) {
    for (const [name, entry] of Object.entries(cfg[table] || {})) if (entry && entry[key]) names.push(`${table}.${name}.${key}`);
  }
  return h('div', { class: 'app-setting' },
    h('span', { class: 'ui-secondary' }, 'Where a local model runs and which program runs a backend live in the user settings file on the computer that runs Prism. They can be read there, not changed here.'),
    names.length ? h('details', { class: 'app-raw' }, h('summary', {}, 'Details'), h('pre', {}, names.join('\n'))) : null);
}

// ------------------------------------------------------------------ remote access
// This computer's own settings (never a project's): whether it serves this web app, how it is
// reached, Start / Stop / Restart, the commands a recipe needs, the pairing code and the paired
// browsers; and how another computer controls this one (ssh or Tailscale SSH, nothing hosted).
const remote = { data: null, failed: false, ran: {}, running: '', error: null, way: '' };
const RECIPES = [['ip', 'By IP'], ['hostname', 'By hostname'], ['tailscale', 'Over Tailscale']];
const RECIPE_ABOUT = {
  ip: "Open it at this computer's address on your network. Each browser pairs once with a code.",
  hostname: "Open it at this computer's name on your network. Each browser pairs once with a code.",
  tailscale: 'Open it over HTTPS on your tailnet; only your own devices can reach it. No code needed.',
};
const KIND_WORD = { tailscale: 'Tailscale', private: 'home or office network', public: 'public', loopback: 'this computer only' };
async function loadRemote() {
  try {
    remote.data = await rpc.call('remote.get', app.project ? { path: app.project } : {});
    remote.failed = false;
  } catch (e) {
    if (e.link) return;
    remote.failed = true;
  }
  if (app.tab === 'settings') renderSettings();
}
async function remoteDo(method, params, failText) {
  try {
    const r = await rpc.call(method, params);
    toast((r && (r.message || (r.code && `New code ${r.code}`))) || 'Saved');
    remote.error = null;
  } catch (e) {
    if (e.link) { toast('Reconnecting. Try again in a moment.'); return; }
    remote.error = { text: failText, details: e.message };
  }
  await loadRemote();
}
function remoteStatus(svc, v) {
  const st = v.status.state;
  const word = st === 'running_here' ? 'Running, serving this page' : v.words;
  const status = st.startsWith('running') ? 'running' : st === 'port_busy' ? 'error' : 'waiting';
  return h('div', { class: 'app-check', 'data-status': status, 'data-remote-status': svc },
    h('span', { class: 'ui-status' }, icon(status === 'running' ? 'running' : status === 'error' ? 'error' : 'idle'), word),
    v.needs_restart ? h('span', { class: 'app-check-text' }, 'The settings changed since it started. Restart to use them.') : null,
    v.problem ? h('span', { class: 'app-check-text' }, v.problem) : null,
    v.listen ? h('span', { class: 'app-check-text' }, `Started with --listen ${v.listen}: it serves that address only, whatever is chosen here.`) : null);
}
function remoteControls(svc, v) {
  const title = 'the web app';
  const running = v.status.state.startsWith('running');
  const act = async (what) => {
    if (svc === 'web' && what !== 'start' && v.status.state === 'running_here') {
      const ok = await confirmIt(what === 'stop' ? 'Stop the web app?' : 'Restart the web app?',
        what === 'stop' ? 'This page stops working until the web app is started again on the computer.' : 'This page reconnects in a moment.',
        what === 'stop' ? 'Stop' : 'Restart');
      if (!ok) return;
    }
    remoteDo(`remote.${what}`, { service: svc }, `Couldn't ${what} ${title}.`);
  };
  return h('div', { class: 'app-actions' },
    h('button', { class: 'ui-btn', type: 'button', disabled: running, onclick: () => act('start') }, 'Start'),
    h('button', { class: 'ui-btn', type: 'button', disabled: !running, onclick: () => act('stop') }, 'Stop'),
    h('button', { class: 'ui-btn', type: 'button', onclick: () => act('restart') }, 'Restart'));
}
// Said in Settings > Remote access and in the README: Safari has no web share target (WebKit bug 194593).
const SHARE_NOTE = "Sharing a file or link to Prism from another app works on Android in Chrome, but not on an iPhone, because Safari does not support it (WebKit bug 194593).";
function remoteAddress(label, text) {
  if (!text) return null;
  return h('div', { class: 'app-addr' }, h('span', { class: 'ui-label' }, label),
    h('code', { class: 'app-addr-text' }, text),
    h('button', { class: 'ui-btn ui-btn-quiet', type: 'button', 'aria-label': `Copy ${label.toLowerCase()}`, onclick: () => copyText(text) }, icon('copy'), 'Copy'));
}
function remoteSwitch(key, label, about, on) {
  const input = h('input', {
    type: 'checkbox', role: 'switch', checked: on, 'aria-label': label,
    onchange: async (e) => {
      const want = e.target.checked;
      if (!want && key === 'web' && remote.data && remote.data.web.status.state === 'running_here') {
        if (!await confirmIt('Turn off the web app?', 'This page stops working until the web app is turned on again on the computer.', 'Turn off')) { e.target.checked = true; return; }
      }
      remoteDo('remote.set', { key, value: want }, "That switch couldn't be changed.");
    },
  });
  return h('label', { class: 'app-switch' }, input, h('span', { class: 'app-switch-main' },
    h('span', { class: 'app-item-name' }, label), h('span', { class: 'app-item-detail' }, about)));
}
function remotePort(key, value) {
  const input = h('input', { class: 'ui-input app-port', type: 'number', inputmode: 'numeric', min: 1024, max: 65535, value: String(value), 'aria-label': 'Web app port' });
  const save = () => { if (input.value && Number(input.value) !== value) remoteDo('remote.set', { key, value: Number(input.value) }, "That port couldn't be saved."); };
  input.addEventListener('change', save);
  input.addEventListener('keydown', (e) => { if (e.key === 'Enter') { e.preventDefault(); save(); } });
  return h('label', { class: 'app-field' }, h('span', { class: 'ui-label' }, 'Port'), input);
}
function remotePick(key, label, value, options) {
  const sel = h('select', { class: 'ui-select', 'aria-label': label, onchange: (e) => remoteDo('remote.set', { key, value: e.target.value }, "That choice couldn't be saved.") },
    options.map(([v, text]) => h('option', { value: v, selected: v === value }, text)));
  return h('label', { class: 'app-field' }, h('span', { class: 'ui-label' }, label), sel);
}
function remotePairing(d) {
  const kids = [h('div', { class: 'app-sub' }, 'Pairing')];
  if (d.code) {
    kids.push(h('div', { class: 'app-paircode', 'aria-label': `Pairing code ${d.code}` }, d.code),
      h('span', { class: 'ui-secondary' }, `Type it on the phone's "Pair this browser" page. Good for ${Math.max(1, Math.ceil(d.code_left / 60))} more min, one browser, 5 tries.`));
  } else {
    kids.push(h('span', { class: 'ui-secondary' }, 'No code is showing. A browser that is not paired yet needs one.'));
  }
  kids.push(h('div', { class: 'app-actions' }, h('button', { class: 'ui-btn', type: 'button', onclick: () => remoteDo('remote.code', { service: 'web' }, "A code couldn't be made.") }, d.code ? 'New code' : 'Show a code')));
  kids.push(h('div', { class: 'app-sub' }, `Paired browsers (${d.browsers.length})`));
  if (!d.browsers.length) kids.push(h('span', { class: 'ui-secondary' }, 'None yet.'));
  kids.push(h('div', { class: 'app-items' }, d.browsers.map((b) => h('div', { class: 'app-item', 'data-browser': b.name },
    h('div', { class: 'app-item-main' }, h('span', { class: 'app-item-name' }, b.name),
      h('span', { class: 'app-item-detail' }, `First seen ${whenText(b.first_seen * 1000)} · last seen ${ago(b.last_seen * 1000)}`)),
    h('button', { class: 'ui-btn ui-btn-quiet', type: 'button', 'aria-label': `Remove ${b.name}`, onclick: async () => {
      if (await confirmIt(`Remove ${b.name}?`, 'That browser has to pair again with a new code.', 'Remove')) remoteDo('remote.forget', { id: b.id }, "That browser couldn't be removed.");
    } }, 'Remove')))));
  return kids;
}
function remoteCommands(d) {
  if (!d.commands.length) return [];
  return [h('div', { class: 'app-sub' }, 'What this computer needs'), ...cmdRows(d.commands, true)];
}
// Commands with Copy, and Run (through the OS's own password prompt) when `run`; the other
// computer's commands are Copy only.
function cmdRows(list, run) {
  const kids = [];
  for (const c of list) {
    const ran = remote.ran[c.id];
    kids.push(h('div', { class: 'app-cmd', 'data-cmd': c.id },
      h('span', { class: 'app-item-name' }, c.title),
      c.note ? h('span', { class: 'app-item-detail' }, c.note) : null,
      c.command ? h('code', { class: 'app-cmd-text' }, c.command) : null,
      c.command ? h('div', { class: 'app-actions' },
        h('button', { class: 'ui-btn ui-btn-quiet', type: 'button', 'aria-label': `Copy: ${c.command}`, onclick: () => copyText(c.command) }, icon('copy'), 'Copy'),
        !run ? null : h('button', { class: 'ui-btn', type: 'button', disabled: remote.running === c.id, 'aria-label': `Run: ${c.command}`, onclick: async () => {
          if (!await confirmIt('Run this command?', `${c.command}${c.admin ? '\n\nThe computer asks for its password in its own window, on its own screen. Prism never sees it.' : ''}`, 'Run')) return;
          remote.running = c.id; renderSettings();
          try { remote.ran[c.id] = await rpc.call('remote.run', { id: c.id }); }
          catch (e) { remote.ran[c.id] = { ok: false, command: c.command, output: e.message }; }
          remote.running = ''; await loadRemote();
        } }, remote.running === c.id ? 'Running…' : 'Run')) : null,
      ran ? h('div', { class: 'app-check', 'data-status': ran.ok ? 'ok' : 'error' },
        h('span', { class: 'ui-status' }, icon(ran.ok ? 'ok' : 'error'), ran.ok ? 'Done' : 'Did not work'),
        h('pre', { class: 'app-cmd-out' }, ran.output)) : null));
  }
  return kids;
}
function remoteSection() {
  const d = remote.data;
  if (remote.failed) return section('remote', 'Remote access', '', true, [errorBox("Remote access couldn't be read.")]);
  if (!d) return section('remote', 'Remote access', '', settings.open.remote ?? !app.project, [h('div', { class: 'ui-skeleton' })]);
  const s = d.settings;
  const sum = s.web ? d.web.status.state === 'running_here' ? 'Running' : d.web.words : 'Off';
  const body = [h('p', { class: 'ui-secondary' }, "This computer's own settings: whether it serves this app, how it is reached, and how another computer controls this one.")];
  if (remote.error) body.push(errorBox(remote.error.text, remote.error.details));
  body.push(remoteSwitch('web', 'Web app', 'This app, for your phone and other browsers.', s.web));
  if (s.web || d.web.status.state.startsWith('running')) {
    body.push(h('div', { class: 'app-segment', role: 'group', 'aria-label': 'How it is reached' },
      RECIPES.map(([r, label]) => h('button', { class: 'ui-btn', type: 'button', 'aria-pressed': String(s.web_recipe === r),
        onclick: () => { if (s.web_recipe !== r) remoteDo('remote.set', { key: 'web_recipe', value: r }, "That recipe couldn't be saved."); } }, label))),
      h('span', { class: 'ui-secondary' }, RECIPE_ABOUT[s.web_recipe]));
    const fields = [];
    if (s.web_recipe !== 'tailscale') {
      const ifs = d.interfaces.filter((i) => i.kind !== 'loopback' || i.ip === s.web_address);
      const cur = s.web_address || (ifs.find((i) => !i.ip.includes(':')) || {}).ip || '';
      fields.push(remotePick('web_address', 'Address', cur, ifs.map((i) => [i.ip, `${i.ip} · ${i.name} (${KIND_WORD[i.kind] || i.kind})`])));
    }
    if (s.web_recipe === 'hostname') {
      const names = d.hostnames.slice();
      if (s.web_hostname && !names.includes(s.web_hostname)) names.push(s.web_hostname);
      fields.push(remotePick('web_hostname', 'Name', s.web_hostname || names[0] || '', names.map((n) => [n, n])));
    }
    if (s.web_recipe === 'tailscale' && d.tailscale_problem) fields.push(errorBox(d.tailscale_problem));
    fields.push(remotePort('web_port', s.web_port));
    body.push(h('div', { class: 'app-fields' }, fields));
    body.push(remoteAddress('Address to open', d.web.address), remoteStatus('web', d.web), remoteControls('web', d.web),
      h('p', { class: 'ui-secondary app-share-note', 'data-share-note': '1' }, SHARE_NOTE));
    if (d.pairing) body.push(...remotePairing(d));
  }
  body.push(...remoteCommands(d), ...controlWays(d));
  return section('remote', 'Remote access', sum, settings.open.remote ?? !app.project, body);
}
// Control this computer from another one: Prism there reaches this one over ssh or Tailscale SSH
// (prism remote). The steps for this computer (Copy, Run) and the ones to type on the other one.
function controlWays(d) {
  const ways = d.control || [];
  if (!ways.length) return [];
  const key = ways.some((w) => w.key === remote.way) ? remote.way : (ways.find((w) => w.key === 'tailscale' && !w.problem) || ways[0]).key;
  const w = ways.find((x) => x.key === key);
  const kids = [h('div', { class: 'app-sub', id: 'control-head' }, 'Control this computer from another one'),
    h('span', { class: 'ui-secondary' }, 'Prism on your other computer reaches this one over ssh and runs its projects here. Prism listens on nothing for this.'),
    h('div', { class: 'app-segment', role: 'group', 'aria-label': 'How the other computer reaches this one' },
      ways.map((x) => h('button', { class: 'ui-btn', type: 'button', 'aria-pressed': String(x.key === key), onclick: () => { remote.way = x.key; renderSettings(); } }, x.title))),
    h('span', { class: 'ui-secondary' }, w.about)];
  if (w.problem) kids.push(errorBox(w.problem));
  kids.push(remoteAddress('The other computer logs in as', w.target));
  const box = [];
  if (w.here.length) box.push(h('div', { class: 'app-sub' }, 'On this computer, once'), ...cmdRows(w.here, true));
  if (w.there.length) box.push(h('div', { class: 'app-sub' }, 'On the other computer'), ...cmdRows(w.there, false));
  kids.push(h('div', { class: 'app-control', 'data-way': w.key }, box));
  return kids;
}

// ------------------------------------------------------------------ notifications
// Settings > Notifications: this computer's own (the user settings, like Remote access). Web push
// needs HTTPS (the Over Tailscale recipe); on an iPhone, the app added to the Home Screen.
const notif = { data: null, failed: false, sub: null, busy: false, error: null };
const isIOS = () => /iPad|iPhone|iPod/.test(navigator.userAgent) || (navigator.platform === 'MacIntel' && navigator.maxTouchPoints > 1);
const standalone = () => matchMedia('(display-mode: standalone)').matches || navigator.standalone === true;
function pushSupport() {
  if (!window.isSecureContext) return 'http';
  if (isIOS() && !standalone()) return 'ios';
  if (!('serviceWorker' in navigator) || !('PushManager' in window) || !('Notification' in window)) return 'none';
  return 'ok';
}
function b64bytes(s) {
  const b = atob(s.replace(/-/g, '+').replace(/_/g, '/') + '==='.slice((s.length + 3) % 4));
  return Uint8Array.from(b, (c) => c.charCodeAt(0));
}
async function loadNotif() {
  try {
    notif.data = await rpc.call('push.get', {});
    notif.failed = false;
  } catch (e) {
    if (e.link) return;
    notif.failed = true;
  }
  await thisBrowser();
  if (app.tab === 'settings') renderSettings();
}
// Whether this browser has a subscription the computer still knows.
async function thisBrowser() {
  notif.sub = null;
  if (pushSupport() !== 'ok' || !notif.data) return;
  try {
    const reg = await navigator.serviceWorker.getRegistration('/');
    const s = reg && await reg.pushManager.getSubscription();
    const id = localStorage.getItem('prism.push');
    if (s && id && notif.data.browsers.some((b) => b.id === id)) notif.sub = id;
  } catch (e) { /* no service worker yet */ }
}
async function pushOn() {
  // The permission is asked first, straight from the tap (iOS asks only from a tap).
  const perm = await Notification.requestPermission();
  if (perm !== 'granted') { notif.error = perm === 'denied' ? 'blocked' : null; renderSettings(); return; }
  notif.busy = true; notif.error = null; renderSettings();
  try {
    const reg = await navigator.serviceWorker.register('/sw.js');
    await navigator.serviceWorker.ready;
    const key = b64bytes(notif.data.key);
    let s = await reg.pushManager.getSubscription();
    const old = s && s.options && s.options.applicationServerKey && new Uint8Array(s.options.applicationServerKey);
    if (s && old && (old.length !== key.length || old.some((v, i) => v !== key[i]))) { await s.unsubscribe(); s = null; }
    if (!s) s = await reg.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: key });
    const r = await fetch('/api/push', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ subscription: s.toJSON() }) });
    const j = await r.json();
    if (!r.ok) throw new Error(j.error || `HTTP ${r.status}`);
    localStorage.setItem('prism.push', j.id);
    toast('Notifications are on for this browser');
  } catch (e) {
    notif.error = { text: "Notifications couldn't be turned on.", details: e.message };
  }
  notif.busy = false;
  await loadNotif();
}
async function pushOff() {
  notif.busy = true; renderSettings();
  try {
    const reg = await navigator.serviceWorker.getRegistration('/');
    const s = reg && await reg.pushManager.getSubscription();
    if (s) await s.unsubscribe();
    const id = localStorage.getItem('prism.push');
    if (id) await fetch('/api/push', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ off: id }) });
    localStorage.removeItem('prism.push');
    toast('Notifications are off for this browser');
  } catch (e) {
    notif.error = { text: "Notifications couldn't be turned off.", details: e.message };
  }
  notif.busy = false;
  await loadNotif();
}
async function notifDo(method, params, failText) {
  try {
    const r = await rpc.call(method, params);
    toast((r && r.message) || 'Saved');
    notif.error = null;
  } catch (e) {
    if (e.link) { toast('Reconnecting. Try again in a moment.'); return; }
    notif.error = { text: failText, details: e.message };
  }
  await loadNotif();
}
function notifThisBrowser() {
  const support = pushSupport();
  if (support === 'http') {
    const d = remote.data;
    const ts = d && d.settings.web_recipe === 'tailscale' && /^https:/.test(d.web.address) ? d.web.address : '';
    return [h('div', { class: 'app-note', 'data-push': 'http' },
      h('strong', {}, 'Notifications need the Tailscale (HTTPS) address.'), ' ',
      'This page is plain HTTP, and browsers only allow notifications over HTTPS.',
      ts ? ` Open ${ts} on this phone and turn them on there.` : ' Choose Over Tailscale in Remote access, restart the web app, then open its https address here.'),
    ts ? remoteAddress('HTTPS address', ts) : d ? h('div', { class: 'app-actions' },
      h('button', { class: 'ui-btn', type: 'button', onclick: () => remoteDo('remote.set', { key: 'web_recipe', value: 'tailscale' }, "That recipe couldn't be saved.") }, 'Use Over Tailscale')) : null];
  }
  if (support === 'ios') {
    return [h('div', { class: 'app-note', 'data-push': 'ios' },
      h('strong', {}, 'On iPhone, add Prism to the Home Screen first.'), ' ',
      'Tap Share, then Add to Home Screen. Open Prism from the Home Screen and turn notifications on here.')];
  }
  if (support === 'none') return [h('div', { class: 'app-note', 'data-push': 'none' }, "This browser can't show notifications.")];
  const blocked = Notification.permission === 'denied';
  const on = !!notif.sub;
  const word = blocked ? 'Blocked in this browser\'s settings' : on ? 'On for this browser' : 'Off for this browser';
  const status = blocked ? 'error' : on ? 'ok' : 'waiting';
  return [h('div', { class: 'app-check', 'data-status': status, 'data-push': 'browser' },
    h('span', { class: 'ui-status' }, icon(blocked ? 'error' : on ? 'ok' : 'idle'), word),
    blocked ? h('span', { class: 'app-check-text' }, 'Allow notifications for this site in the browser or phone settings, then come back.') : null),
  h('div', { class: 'app-actions' }, on
    ? h('button', { class: 'ui-btn', type: 'button', disabled: notif.busy, onclick: pushOff }, 'Turn off for this browser')
    : h('button', { class: 'ui-btn ui-btn-primary', type: 'button', disabled: notif.busy || blocked, onclick: pushOn }, notif.busy ? 'Turning on…' : 'Turn on notifications'))];
}
function notifSection() {
  const d = notif.data;
  if (notif.failed) return section('notify', 'Notifications', '', true, [errorBox("Notifications couldn't be read.")]);
  if (!d) return section('notify', 'Notifications', '', settings.open.notify ?? !app.project, [h('div', { class: 'ui-skeleton' })]);
  const support = pushSupport();
  const sum = support === 'http' ? 'Needs HTTPS' : notif.sub ? 'On' : `${d.browsers.length} ${d.browsers.length === 1 ? 'browser' : 'browsers'}`;
  const body = [h('p', { class: 'ui-secondary' }, "A notification on your phone or computer when Prism needs you, finishes or fails. This computer's own setting.")];
  if (notif.error === 'blocked') body.push(errorBox('Notifications are blocked for this site. Allow them in the browser or phone settings.'));
  else if (notif.error) body.push(errorBox(notif.error.text, notif.error.details));
  body.push(...notifThisBrowser());
  for (const k of d.kinds) {
    body.push(h('label', { class: 'app-switch' },
      h('input', { type: 'checkbox', role: 'switch', checked: k.on, 'aria-label': k.label, onchange: (e) => notifDo('push.set', { kind: k.key, on: e.target.checked }, "That switch couldn't be changed.") }),
      h('span', { class: 'app-switch-main' }, h('span', { class: 'app-item-name' }, k.label), h('span', { class: 'app-item-detail' }, k.about))));
  }
  body.push(h('div', { class: 'app-actions' },
    h('button', { class: 'ui-btn', type: 'button', disabled: !d.browsers.length, onclick: () => notifDo('push.test', {}, "The test couldn't be sent.") }, 'Send test')));
  body.push(h('div', { class: 'app-sub' }, `Browsers with notifications (${d.browsers.length})`));
  if (!d.browsers.length) body.push(h('span', { class: 'ui-secondary' }, 'None yet.'));
  body.push(h('div', { class: 'app-items' }, d.browsers.map((b) => h('div', { class: 'app-item', 'data-push-browser': b.name },
    h('div', { class: 'app-item-main' }, h('span', { class: 'app-item-name' }, b.id === notif.sub ? `${b.name} (this one)` : b.name),
      h('span', { class: 'app-item-detail' }, `On since ${whenText(b.created * 1000)}${b.last_sent ? ` · last sent ${ago(b.last_sent * 1000)}` : ''}`),
      b.last_error ? h('span', { class: 'app-item-detail app-push-error' }, `Last one did not arrive: ${b.last_error}`) : null),
    h('button', { class: 'ui-btn ui-btn-quiet', type: 'button', 'aria-label': `Remove ${b.name} from notifications`, onclick: async () => {
      if (await confirmIt(`Stop notifications to ${b.name}?`, 'That browser gets no more notifications until it turns them on again.', 'Remove')) notifDo('push.forget', { id: b.id }, "That browser couldn't be removed.");
    } }, 'Remove')))));
  return section('notify', 'Notifications', sum, settings.open.notify ?? !app.project, body);
}

// ------------------------------------------------------------------ harnesses
// Settings > Harnesses > Fallback order: the user's own list (empty: no fallback). When a harness
// is out of tokens or can't be reached, a chat asks before it moves to the next one; a run
// follows the list and logs it.
const fallback = { data: null, failed: false, error: null };
async function loadFallback() {
  try {
    fallback.data = await rpc.call('fallback.get', app.project ? { path: app.project } : {});
    fallback.failed = false;
  } catch (e) {
    if (e.link) return;
    fallback.failed = true;
  }
  if (app.tab === 'settings') renderSettings();
}
async function saveFallback(order) {
  try {
    const r = await rpc.call('fallback.set', app.project ? { path: app.project, order } : { order });
    toast(r.message || 'Saved');
    fallback.error = null;
  } catch (e) {
    if (e.link) { toast('Reconnecting. Try again in a moment.'); return; }
    fallback.error = { text: "The fallback order couldn't be saved.", details: e.message };
  }
  await loadFallback();
}
async function saveUsed(used) {
  try {
    await rpc.call('harnesses.used_set', { used });
    fallback.error = null;
  } catch (e) {
    if (e.link) { toast('Reconnecting. Try again in a moment.'); return; }
    fallback.error = { text: "The list of harnesses you use couldn't be saved.", details: e.message };
  }
  await loadFallback();
}
function harnessSection() {
  const d = fallback.data;
  const open = settings.open.harnesses ?? false;
  if (fallback.failed) return section('harnesses', 'Harnesses', '', true, [errorBox("The harnesses couldn't be read.")]);
  if (!d) return section('harnesses', 'Harnesses', '', open, [h('div', { class: 'ui-skeleton' })]);
  const order = d.order || [];
  const byKey = Object.fromEntries((d.harnesses || []).map((x) => [x.key, x]));
  const words = (k) => (byKey[k] ? `${byKey[k].model} via ${byKey[k].harness}` : k);
  const used = d.used || [];
  const body = [h('div', { class: 'app-sub' }, 'Harnesses I use'),
    h('p', { class: 'ui-secondary' }, "Claude is always on. Tick another harness and Prism also checks that it is installed and signed in. Left unticked, Prism never checks it. Your own setting, for every project."),
    h('div', { class: 'app-items', 'data-used': 'list' }, (d.others || []).map((x) => h('label', { class: 'app-item', 'data-used-key': x.key },
      h('input', { type: 'checkbox', checked: used.includes(x.key), 'aria-label': `I use ${x.name}`,
        onchange: (ev) => saveUsed(ev.target.checked ? [...used, x.key] : used.filter((k) => k !== x.key)) }),
      h('span', { class: 'app-item-name' }, x.name), h('span', { class: 'app-item-detail' }, x.installed ? 'Installed' : 'Not installed')))),
    h('div', { class: 'app-sub' }, 'Fallback order'),
    h('p', { class: 'ui-secondary' }, "When a harness is out of tokens or can't be reached, Prism moves to the next one on this list. A chat asks you first; a run follows the list and logs it. Empty: no fallback. Your own setting, for every project.")];
  if (fallback.error) body.push(errorBox(fallback.error.text, fallback.error.details));
  if (!order.length) body.push(h('span', { class: 'ui-secondary', 'data-fallback': 'none' }, 'No fallback list.'));
  const move = (i, j) => { const o = order.slice(); [o[i], o[j]] = [o[j], o[i]]; saveFallback(o); };
  body.push(h('div', { class: 'app-items', 'data-fallback': 'order' }, order.map((k, i) => h('div', { class: 'app-item', 'data-fallback-key': k },
    h('div', { class: 'app-item-main' }, h('span', { class: 'app-item-name' }, `${i + 1}. ${k}`), h('span', { class: 'app-item-detail' }, words(k))),
    h('button', { class: 'ui-btn ui-btn-quiet', type: 'button', disabled: i === 0, 'aria-label': `Move ${k} up`, onclick: () => move(i, i - 1) }, 'Up'),
    h('button', { class: 'ui-btn ui-btn-quiet', type: 'button', 'aria-label': `Remove ${k} from the fallback order`, onclick: () => saveFallback(order.filter((x) => x !== k)) }, 'Remove')))));
  const rest = (d.harnesses || []).filter((x) => !order.includes(x.key));
  if (rest.length) {
    body.push(h('div', { class: 'app-actions' }, rest.map((x) => h('button', {
      class: 'ui-btn', type: 'button', 'data-fallback-add': x.key, title: x.installed ? '' : 'Not installed on this computer',
      onclick: () => saveFallback([...order, x.key]),
    }, `Add ${x.key} (${x.model} via ${x.harness}${x.installed ? '' : ', not installed'})`))));
  }
  if (order.length) body.push(h('div', { class: 'app-actions' }, h('button', { class: 'ui-btn ui-btn-quiet', type: 'button', onclick: () => saveFallback([]) }, 'Clear the list')));
  if (d.count != null) body.push(h('span', { class: 'ui-secondary', 'data-fallback': 'count' }, `Fallbacks in this project so far: ${d.count}`));
  return section('harnesses', 'Harnesses', order.length ? order.join(' → ') : 'No fallback', open, body);
}

// ---- the phone's Share sheet: the service worker kept what was shared (see sw.js) and opened
// the app at /?share=<id>. The person picks the chat; the files become attachments and the text
// and link go in the message box, unsent.
async function readShare(id) {
  if (!/^[a-z0-9-]+$/i.test(id) || !window.caches) return null;
  const cache = await caches.open('prism-share');
  const metaRes = await cache.match(`/__share/${id}/meta`);
  if (!metaRes) return null;
  const meta = await metaRes.json();
  const files = [];
  for (let i = 0; i < (meta.files || []).length; i++) {
    const r = await cache.match(`/__share/${id}/${i}`);
    if (!r) continue;
    const f = meta.files[i];
    files.push(new File([await r.blob()], f.name || `shared-${i + 1}`, { type: f.type || '' }));
  }
  for (const k of await cache.keys()) if (k.url.includes(`/__share/${id}/`)) await cache.delete(k);
  const text = [meta.text, meta.url].map((x) => (x || '').trim()).filter(Boolean);
  // Many apps put the link in the text as well: it goes in once.
  if (text.length === 2 && text[0].includes(text[1])) text.pop();
  return { text: text.join('\n') || (meta.title || '').trim(), files };
}
async function takeShare(id) {
  if (id === 'lost') { toast("That share didn't reach Prism. Open Prism, then share again."); return; }
  let got = null;
  try { got = await readShare(id); } catch (e) { /* said below */ }
  if (!got || (!got.text && !got.files.length)) { toast("That share couldn't be read. Share it again."); return; }
  shareSheet(got);
}
function shareSummary(got) {
  const names = got.files.map((f) => f.name);
  const parts = [];
  if (names.length) parts.push(names.length > 3 ? `${names.slice(0, 3).join(', ')} and ${names.length - 3} more` : names.join(', '));
  if (got.text) parts.push(got.text.length > 80 ? `${got.text.slice(0, 80)}…` : got.text);
  return parts.join(' · ');
}
// Which project: the one you are in; with none, a list of projects first.
async function shareSheet(got) {
  const path = app.project;
  const proj = app.projects.find((p) => p.path === path && !p.missing);
  if (!proj) {
    const rows = app.projects.filter((p) => !p.missing).map((p) => h('button', { class: 'ui-menu-item app-choice', type: 'button', role: 'menuitem',
      onclick: () => { $('#share-sheet').close(); setProject(p.path); shareSheet(got); } }, h('span', { class: 'app-choice-main' }, h('span', {}, p.name))));
    sheet('share-sheet', 'Send this to…', h('div', {}, h('p', { class: 'ui-secondary' }, shareSummary(got)),
      rows.length ? h('div', { class: 'ui-menu', role: 'menu', 'aria-label': 'Projects' }, rows) : h('p', { class: 'ui-secondary' }, 'Add a project on Home first.')));
    return;
  }
  let chats = [];
  try { chats = ((await rpc.call('chats', { path: proj.path })).chats || []).slice().sort((a, b) => b.last_used - a.last_used); } catch (e) { /* New chat still works */ }
  const pick = async (c) => {
    $('#share-sheet').close();
    navShow(false);
    if (c) await navChat(proj.path, c);
    else { setProject(proj.path); if (app.tab !== 'chat') show('chat'); await openChat(); newChat(); }
    if (got.text) {
      const box = $('#message');
      box.value = box.value.trim() ? `${box.value.trim()}\n${got.text}` : got.text;
      box.dispatchEvent(new Event('input', { bubbles: true }));
    }
    if (got.files.length) await attachFiles(got.files);
  };
  const row = (label, cap, c, cls) => h('button', { class: 'ui-menu-item app-choice' + (cls ? ` ${cls}` : ''), type: 'button', role: 'menuitem', onclick: () => pick(c) },
    h('span', { class: 'app-choice-main' }, h('span', {}, label), cap ? h('span', { class: 'app-choice-cap' }, cap) : null));
  sheet('share-sheet', 'Send this to…', h('div', {},
    h('p', { class: 'ui-secondary' }, shareSummary(got)),
    h('div', { class: 'ui-menu-heading' }, proj.name),
    h('div', { class: 'ui-menu', role: 'menu', 'aria-label': `Chats of ${proj.name}` }, row('New chat', '', null, 'app-sharenew'), chats.map((c) => row(c.title, c.state === 'running' ? 'Running' : '', c)))));
}

// A notification's tap opens what it is about: a project's chat, its runs or a plan.
async function openTarget(href) {
  let q;
  try { q = new URL(href, location.origin).searchParams; } catch (e) { return; }
  const open = q.get('open');
  const path = q.get('path') || '';
  if (open === 'settings') { show('settings'); return; }
  if (!path || !['chat', 'runs', 'plan'].includes(open)) return;
  navShow(false);
  if (open === 'runs') { setProject(path); show('runs'); return; }
  if (open === 'plan') {
    setProject(path); show('plan');
    if (q.get('plan')) await resumePlan(q.get('plan'));
    return;
  }
  const id = q.get('chat') || '';
  let c = { id, session: q.get('session') || '' };
  try {
    const list = (await rpc.call('chats', { path })).chats || [];
    c = list.find((x) => x.id === id) || (id ? { id } : c);
  } catch (e) { /* opened with what the notification said */ }
  await navChat(path, c);
}

function renderSettings(force) {
  const view = $('#view-settings');
  // A model-server form being typed in is not drawn again by a background reload: that would drop
  // the text and the cursor. Its own actions draw it (force).
  if (!force && ms.form && (ms.form.dirty || view.querySelector('form[data-ms=form]')?.contains(document.activeElement))) return;
  if (!app.project) {
    for (const d of document.querySelectorAll('#view-settings details.app-sec')) settings.open[d.dataset.sec] = d.open;
    setKids(view, h('div', { class: 'app-page' }, themeSetting(), remoteSection(), notifSection(), modelServersOnly(), harnessSection(), updatesSection(), docModelsSection(),
      h('p', { class: 'ui-secondary' }, 'Pick a project on Home to see its settings.'),
      h('button', { class: 'ui-btn ui-btn-primary', type: 'button', onclick: () => show('home') }, 'Go to Home')));
    return;
  }
  for (const d of document.querySelectorAll('#view-settings details.app-sec')) settings.open[d.dataset.sec] = d.open;
  const kids = [themeSetting(), remoteSection(), notifSection(), harnessSection(), updatesSection(), docModelsSection()];
  if (settings.failed === 'setup' || (settings.failed && setupFailed(app.project))) {
    // Greyed, not an error: the banner above says why and offers Try again.
    kids.push(h('p', { class: 'ui-secondary app-setupoff', 'aria-disabled': 'true' }, "This project's own settings (checks, rules, memory, helpers) need Prism set up in this folder."));
  } else if (settings.failed) kids.push(errorBox(settings.failed));
  else if (!settings.data) kids.push(h('div', { class: 'ui-skeleton' }), h('div', { class: 'ui-skeleton' }));
  else kids.push(checkupSection(), sizesSection(), modelsSection(), ...Object.keys(LISTS).map(listSection), userLevelNote());
  setKids(view, h('div', { class: 'app-page' }, kids));
  if (settings.reveal && settings.path === app.project) {
    const target = view.querySelector(`details[data-sec="${settings.reveal}"]`);
    if (target) {
      target.open = true;
      target.scrollIntoView({ block: 'start' });
      settings.reveal = null;
    }
  }
}

// ------------------------------------------------------------------ files and changes
// A read-only look at the project: the folder tree, a file with line numbers and light colours,
// and what changed in git. Paths are project-relative; the host confines every request.
const files = {
  path: null, seg: 'files', open: new Set(), dirs: new Map(), ignored: false, query: '', hits: null,
  view: null, error: null, git: null, log: null, gitError: null, timer: 0, ask: 0,
};
function resetFiles(path) {
  Object.assign(files, {
    path, seg: files.seg, open: new Set(), dirs: new Map(), hits: null, query: '', view: null, error: null,
    git: null, log: null, gitError: null,
  });
}
// The quiet text at the right of a file row (a size, a folder): its words in their own order.
const fsize = (text) => h('span', { class: 'app-fsize' }, h('bdi', {}, text));
const sizeWords = (n) => (n < 1024 ? `${n} B` : n < 1048576 ? `${Math.round(n / 1024)} KB` : `${(n / 1048576).toFixed(1)} MB`);
async function openFiles() {
  if (!app.project) { resetFiles(null); noProject('files', 'its files'); return; }
  if (files.path !== app.project) resetFiles(app.project);
  renderFiles();
  if (!rpc.up) return;
  if (files.seg === 'changes') loadChanges(); else refreshFiles();
}
// Read the tree again, with its open folders, keeping what is shown until the answer comes.
// Folders that are shut are forgotten, so they are read afresh when opened.
async function refreshFiles() {
  if (!files.path || !rpc.up) return;
  for (const d of [...files.dirs.keys()]) if (d && !files.open.has(d)) files.dirs.delete(d);
  await Promise.all(['', ...files.open].map(loadDir));
  if (files.query) searchFiles(files.query);
}
// After a turn (it may have changed files): the Files tab, when it is the one shown, is read again.
function filesChanged() {
  clearTimeout(files.again);
  files.again = setTimeout(() => {
    if (app.tab !== 'files' || files.path !== chat.path || files.view) return;
    if (files.seg === 'changes') loadChanges(); else refreshFiles();
  }, 300);
}
async function loadDir(dir) {
  const path = files.path;
  try {
    const r = await rpc.call('files.list', { path, dir, ignored: files.ignored });
    if (path !== files.path) return;
    files.dirs.set(dir, r.entries);
    files.error = null;
  } catch (e) {
    if (e.link || path !== files.path) return;
    files.error = "The files couldn't be listed.";
  }
  if (app.tab === 'files') renderFiles();
}
async function toggleDir(dir) {
  if (files.open.has(dir)) files.open.delete(dir); else {
    files.open.add(dir);
    if (!files.dirs.has(dir)) await loadDir(dir);
  }
  renderFiles();
}
async function showIgnored(on) {
  files.ignored = on;
  files.dirs = new Map();
  files.hits = null;
  await Promise.all(['', ...files.open].map(loadDir));
  if (files.query) searchFiles(files.query);
}
function searchFiles(q) {
  files.query = q;
  clearTimeout(files.timer);
  if (!q.trim()) { files.hits = null; renderFiles(); return; }
  files.timer = setTimeout(async () => {
    const ask = ++files.ask;
    try {
      const r = await rpc.call('files.search', { path: files.path, query: q, ignored: files.ignored });
      if (ask !== files.ask) return;
      files.hits = r;
    } catch (e) { if (e.link) return; files.hits = { hits: [], cut: false, failed: true }; }
    renderFiles();
  }, 200);
}
const esc = (t) => t.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');

// ---- syntax colours: highlight.js (vendored, /vendor/highlight.min.js), by file type or by the
// language a code block names. Colours come from the tokens (app.css, .hljs-*).
const LANG_OF = { h: 'c', hpp: 'cpp', cc: 'cpp', ino: 'cpp', mjs: 'javascript', cjs: 'javascript', jsx: 'javascript', tsx: 'typescript', htm: 'xml', html: 'xml', svg: 'xml', yml: 'yaml', toml: 'ini', cfg: 'ini', conf: 'ini', zsh: 'bash', md: 'markdown', rs: 'rust', py: 'python' };
// The highlight.js language of a file name or a code block's word, or null.
function langOf(name, isWord) {
  if (!window.hljs || !name) return null;
  const w = String(name).toLowerCase();
  const ext = isWord ? w : (w.includes('.') ? w.split('.').pop() : (w === 'makefile' ? 'makefile' : (w === 'dockerfile' ? 'dockerfile' : '')));
  const lang = LANG_OF[ext] || ext;
  return lang && hljs.getLanguage(lang) ? lang : null;
}
// HTML of `text` coloured as `lang` (escaped text when there is none).
function colour(text, lang) {
  if (!lang) return esc(text);
  try { return hljs.highlight(text, { language: lang, ignoreIllegals: true }).value; } catch (e) { return esc(text); }
}
function highlight(text, name) { return colour(text, langOf(name)); }
// Text with a line-number gutter, scrolling inside its own box.
function codeView(text, name) {
  const lines = text.split('\n');
  if (lines.length > 1 && lines[lines.length - 1] === '') lines.pop();
  const body = h('code', { html: highlight(lines.join('\n'), name) });
  return h('div', { class: 'app-code', tabindex: '0', role: 'region', 'aria-label': `Contents of ${name}` },
    h('pre', { class: 'app-gutter', 'aria-hidden': 'true' }, lines.map((_, i) => i + 1).join('\n')),
    h('pre', { class: 'app-src' }, body));
}
// ---- changes as the Claude app shows them: per file, its name with lines added and removed, the
// changed lines green and red with old and new line numbers and syntax colours, and the
// unchanged lines folded away behind "Show N more lines".
const CONTEXT = 3;
function parseDiff(text) {
  const out = [];
  let f = null; let o = 0; let n = 0;
  for (const l of text.split('\n')) {
    if (l.startsWith('diff --git ')) {
      const m = l.match(/ b\/(.*)$/);
      f = { name: m ? m[1] : l.slice(11), rows: [], add: 0, del: 0 };
      out.push(f);
      continue;
    }
    if (!f) { f = { name: '', rows: [], add: 0, del: 0 }; out.push(f); }
    const hunk = l.match(/^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@(.*)$/);
    if (hunk) { o = Number(hunk[1]); n = Number(hunk[2]); f.rows.push({ kind: 'hunk', text: hunk[3].trim() }); continue; }
    if (!f.rows.length) { if (l.startsWith('+++ ') && !f.name) f.name = l.slice(6); continue; }
    if (l.startsWith('\\')) continue;
    if (l.startsWith('+')) { f.rows.push({ kind: 'add', n: n++, text: l.slice(1) }); f.add++; }
    else if (l.startsWith('-')) { f.rows.push({ kind: 'del', o: o++, text: l.slice(1) }); f.del++; }
    else if (l.startsWith(' ') || (l === '' && f.rows.length)) f.rows.push({ kind: 'ctx', o: o++, n: n++, text: l.slice(1) });
  }
  // A blank last line is the end of the text, not a line of the file.
  for (const x of out) { const r = x.rows[x.rows.length - 1]; if (r && r.kind === 'ctx' && r.text === '') x.rows.pop(); }
  return out.filter((x) => x.name || x.rows.length);
}
function diffRow(r, lang) {
  return h('div', { class: 'app-drow ' + r.kind },
    h('span', { class: 'n o' }, r.o !== undefined ? String(r.o) : ''),
    h('span', { class: 'n w' }, r.n !== undefined ? String(r.n) : ''),
    h('span', { class: 's', 'aria-hidden': 'true' }, r.kind === 'add' ? '+' : r.kind === 'del' ? '−' : ''),
    h('span', { class: 't', html: colour(r.text, lang) || ' ' }));
}
function diffFile(f, many) {
  const lang = langOf(f.name);
  const kids = [];
  if (many || f.name) {
    kids.push(h('div', { class: 'app-dfile' }, h('span', { class: 'name' }, f.name),
      h('span', { class: 'app-counts ui-num' }, h('span', { class: 'add' }, `+${f.add}`), h('span', { class: 'del' }, `−${f.del}`))));
  }
  const rows = f.rows;
  let i = 0;
  while (i < rows.length) {
    const r = rows[i];
    if (r.kind === 'hunk') {
      if (i > 0) kids.push(h('div', { class: 'app-dmore', role: 'separator' }, r.text || '⋯'));
      i++;
      continue;
    }
    if (r.kind !== 'ctx') { kids.push(diffRow(r, lang)); i++; continue; }
    let j = i;
    while (j < rows.length && rows[j].kind === 'ctx') j++;
    const run = rows.slice(i, j);
    const head = i === 0 || rows[i - 1].kind === 'hunk' ? 0 : CONTEXT;
    const tail = j === rows.length || rows[j].kind === 'hunk' ? 0 : CONTEXT;
    if (run.length > head + tail + 1) {
      run.slice(0, head).forEach((x) => kids.push(diffRow(x, lang)));
      const hidden = run.slice(head, run.length - tail);
      const more = h('button', {
        class: 'app-dmore', type: 'button', 'aria-label': `Show ${hidden.length} more unchanged lines`,
        onclick: () => more.replaceWith(...hidden.map((x) => diffRow(x, lang))),
      }, `Show ${hidden.length} more ${hidden.length === 1 ? 'line' : 'lines'}`);
      kids.push(more);
      run.slice(run.length - tail).forEach((x) => kids.push(diffRow(x, lang)));
    } else run.forEach((x) => kids.push(diffRow(x, lang)));
    i = j;
  }
  return kids;
}
function diffView(text, label) {
  const parsed = parseDiff(text);
  return h('div', { class: 'app-dv', tabindex: '0', role: 'region', 'aria-label': label },
    parsed.flatMap((f) => diffFile(f, parsed.length > 1)));
}

function fileRow(name, rel, kind, depth, extra) {
  const dir = kind === 'dir';
  const open = files.open.has(rel);
  const row = h('button', {
    class: 'app-frow' + (extra && extra.ignored ? ' ignored' : ''), type: 'button', style: `padding-left:${8 + depth * 16}px`,
    'aria-expanded': dir ? String(open) : null, 'aria-label': dir ? `Folder ${name}` : `File ${name}`,
    onclick: () => (dir ? toggleDir(rel) : openFile(rel)),
  }, h('span', { class: 'app-fcaret', 'aria-hidden': 'true' }, dir ? (open ? '▾' : '▸') : ''),
  h('span', { class: 'app-fname' }, name + (dir ? '/' : '')),
  extra && extra.size !== undefined && !dir ? fsize(sizeWords(extra.size)) : null);
  return row;
}
function treeRows(dir, depth, out) {
  const list = files.dirs.get(dir);
  if (!list) { out.push(h('div', { class: 'app-fempty', style: `padding-left:${24 + depth * 16}px` }, 'Loading…')); return; }
  for (const e of list) {
    const rel = dir ? `${dir}/${e.name}` : e.name;
    if (e.kind === 'link') continue;
    out.push(fileRow(e.name, rel, e.kind, depth, e));
    if (e.kind === 'dir' && files.open.has(rel)) treeRows(rel, depth + 1, out);
  }
  if (!list.length && depth > 0) out.push(h('div', { class: 'app-fempty', style: `padding-left:${24 + depth * 16}px` }, 'Empty folder'));
}
function segBar() {
  // A folder of repos has no Changes of its own: greyed, and a tap says why.
  const off = innerRepos(files.path).length > 0;
  if (off && files.seg === 'changes') files.seg = 'files';
  const seg = (id, label, greyed) => h('button', {
    class: 'app-segbtn', type: 'button', 'aria-pressed': String(files.seg === id), 'aria-disabled': greyed ? 'true' : null, title: greyed ? UMBRELLA_WHY : null,
    onclick: () => { if (greyed) { setupWhy(); return; } files.seg = id; files.view = null; renderFiles(); openFiles(); },
  }, label);
  return h('div', { class: 'app-seg', role: 'group', 'aria-label': 'Files or changes' }, seg('files', 'Files'), seg('changes', 'Changes', off));
}
function renderFiles() {
  const view = $('#view-files');
  if (!files.path) return;
  if (files.view) { setKids(view, viewerBox()); return; }
  const kids = [segBar()];
  if (files.seg === 'files') kids.push(...filesPane()); else kids.push(...changesPane());
  const keep = document.activeElement && document.activeElement.id === 'file-search';
  const pos = $('#files-scroll') ? $('#files-scroll').scrollTop : 0;
  setKids(view, h('div', { class: 'app-fpane' }, kids[0], h('div', { class: 'app-fscroll', id: 'files-scroll' }, kids.slice(1))));
  $('#files-scroll').scrollTop = pos;
  if (keep) { const s = $('#file-search'); s.focus(); s.setSelectionRange(s.value.length, s.value.length); }
}
function filesPane() {
  const kids = [h('div', { class: 'app-fbar' },
    h('input', {
      class: 'ui-input', id: 'file-search', type: 'search', placeholder: 'Search files by name', 'aria-label': 'Search files by name',
      value: files.query, oninput: (e) => searchFiles(e.target.value), enterkeyhint: 'search', autocapitalize: 'off', autocomplete: 'off',
    }),
    h('label', { class: 'app-ftoggle' }, h('input', { type: 'checkbox', checked: files.ignored, onchange: (e) => showIgnored(e.target.checked) }), 'Show ignored'),
    h('button', { class: 'ui-btn ui-btn-quiet', type: 'button', onclick: refreshFiles }, 'Refresh'))];
  if (files.error) { kids.push(errorBox(files.error)); return kids; }
  if (files.hits) {
    if (!files.hits.hits.length) kids.push(h('div', { class: 'app-fempty' }, files.hits.failed ? "The search didn't work." : 'No file has that in its name.'));
    for (const rel of files.hits.hits) {
      const cut = rel.lastIndexOf('/');
      kids.push(h('button', { class: 'app-frow hit', type: 'button', onclick: () => openFile(rel), 'aria-label': `File ${rel}` },
        h('span', { class: 'app-fname' }, rel.slice(cut + 1)), fsize(cut > 0 ? rel.slice(0, cut) : '')));
    }
    if (files.hits.cut) kids.push(h('div', { class: 'app-fempty' }, 'Only the first 200 are shown. Type more to narrow it.'));
    return kids;
  }
  if (!files.dirs.has('')) { kids.push(h('div', { class: 'ui-skeleton' })); return kids; }
  const rows = [];
  treeRows('', 0, rows);
  if (!rows.length) rows.push(h('div', { class: 'app-fempty' }, 'This project has no files yet.'));
  kids.push(h('div', { class: 'app-ftree', role: 'tree', 'aria-label': 'Project files' }, rows));
  return kids;
}

// ---- opening a file, a diff or a commit: one viewer with a back button. An HTML file opens as
// the page it is, over the whole window (viewer.js); Source there shows its text here. Every
// other file opens in the same viewer by its type, with Save.
function openFile(rel) {
  openViewer({ path: files.path, file: rel }, /\.html?$/i.test(rel) ? () => openFileText(rel) : null);
}
async function openFileText(rel) {
  files.view = { title: rel.split('/').pop(), sub: rel, loading: true, kind: 'file' };
  renderFiles();
  const path = files.path;
  try {
    const r = await rpc.call('files.read', { path, file: rel });
    if (path !== files.path || !files.view || files.view.sub !== rel) return;
    files.view = { title: rel.split('/').pop(), sub: `${rel} · ${sizeWords(r.size)}`, file: rel, kind: 'file', r };
  } catch (e) {
    if (e.link || !files.view) return;
    files.view = { title: rel.split('/').pop(), sub: rel, kind: 'file', failed: "This file couldn't be opened." };
  }
  renderFiles();
}
async function openDiff(rel, label, cp) {
  const path = files.path;
  const title = label || rel;
  const sub = cp ? 'Saved at the end of the turn' : rel ? 'Changes since the last commit' : 'Everything that changed since the last commit';
  const pending = { title, sub, loading: true, kind: 'diff' };
  files.view = pending;
  renderFiles();
  try {
    const params = cp ? { path, chat: chat.topics?.chat || chat.id, checkpoint: cp.id } : rel ? { path, file: rel, full: true } : { path };
    const r = await rpc.call('git.diff', params);
    if (path !== files.path || files.view !== pending) return;
    files.view = { title, sub, kind: 'diff', diff: r.diff, cut: r.cut };
  } catch (e) {
    if (e.link || files.view !== pending) return;
    files.view = { title, sub: '', kind: 'diff', failed: "The changes couldn't be read." };
  }
  renderFiles();
}
async function openCommit(c) {
  files.view = { title: c.subject || c.short, sub: `${c.short} · ${c.author} · ${ago(c.time * 1000)}`, loading: true, kind: 'diff', commit: true };
  renderFiles();
  const path = files.path;
  try {
    const r = await rpc.call('git.show', { path, commit: c.hash });
    if (path !== files.path || !files.view) return;
    files.view = { title: r.subject || c.short, sub: `${c.short} · ${r.author} · ${ago(r.time * 1000)}`, kind: 'diff', diff: r.diff, cut: r.cut, body: r.body, commit: true };
  } catch (e) {
    if (e.link || !files.view) return;
    files.view = { title: c.subject || c.short, sub: '', kind: 'diff', failed: "That commit couldn't be read." };
  }
  renderFiles();
}
function viewerBox() {
  const v = files.view;
  const back = h('button', { class: 'ui-btn ui-btn-quiet app-vback', type: 'button', 'aria-label': 'Back', onclick: () => { files.view = null; renderFiles(); } }, '‹ Back');
  let body;
  if (v.loading) body = h('div', { class: 'ui-skeleton' });
  else if (v.failed) body = errorBox(v.failed);
  else if (v.kind === 'diff') {
    body = v.diff.trim()
      ? h('div', { class: 'app-vbody' }, v.body ? h('p', { class: 'app-vnote' }, v.body) : null, diffView(v.diff, `Changes in ${v.title}`),
        v.cut ? h('div', { class: 'app-fempty' }, 'This is long, so only the start is shown.') : null)
      : h('div', { class: 'app-fempty' }, 'There is nothing to show for this file (it may be empty or not text).');
  } else if (v.r.kind === 'text') body = codeView(v.r.text, v.file);
  else if (v.r.kind === 'image') body = h('div', { class: 'app-vimg' }, h('img', { src: `data:${v.r.mime};base64,${v.r.data}`, alt: v.title }));
  else if (v.r.kind === 'large') body = h('div', { class: 'app-fempty' }, `This file is large (${sizeWords(v.r.size)}), so it is not shown here.`);
  else body = h('div', { class: 'app-fempty' }, `This is not a text file (${sizeWords(v.r.size)}), so it is not shown here.`);
  return h('div', { class: 'app-viewer' },
    h('div', { class: 'app-vhead' }, back, h('div', { class: 'app-vtitle' }, h('strong', {}, v.title), h('span', { class: 'app-vsub' }, v.sub))),
    h('div', { class: 'app-vscroll' }, body));
}

// ---- Changes: the working tree and the recent commits
async function loadChanges() {
  const path = files.path;
  try {
    const [st, lg] = await Promise.all([rpc.call('git.status', { path }), rpc.call('git.log', { path }).catch(() => ({ commits: [] }))]);
    if (path !== files.path) return;
    files.git = st; files.log = lg.commits || []; files.gitError = null;
  } catch (e) {
    if (e.link || path !== files.path) return;
    files.gitError = e.type === 'not_found' ? 'This project is not tracked by git, so there are no changes to show.' : "The changes couldn't be read.";
  }
  if (app.tab === 'files') renderFiles();
}
function changesPane() {
  if (files.gitError) return [h('div', { class: 'app-fempty' }, files.gitError)];
  if (!files.git) return [h('div', { class: 'ui-skeleton' })];
  const g = files.git;
  const total = g.changed.length + g.new.length + g.deleted.length;
  const kids = [h('div', { class: 'app-fbar' },
    h('span', { class: 'app-fnote' }, total ? `${total} ${total === 1 ? 'file' : 'files'} changed${g.branch ? ` on ${g.branch}` : ''}` : `Nothing changed${g.branch ? ` on ${g.branch}` : ''}`),
    h('span', { class: 'grow' }),
    total ? h('button', { class: 'ui-btn ui-btn-quiet', type: 'button', onclick: () => openDiff(null, 'All changes') }, 'See all') : null,
    h('button', { class: 'ui-btn ui-btn-quiet', type: 'button', onclick: loadChanges }, 'Refresh'))];
  const group = (id, title, list, mark) => {
    if (!list.length) return;
    kids.push(h('div', { class: 'app-fgroup' }, `${title} (${list.length})`));
    for (const f of list) {
      const cut = f.lastIndexOf('/');
      kids.push(h('button', { class: 'app-frow change', type: 'button', onclick: () => (id === 'deleted' ? openDiff(f, f.slice(cut + 1)) : openDiff(f, f.slice(cut + 1))), 'aria-label': `${title}: ${f}` },
        h('span', { class: 'app-fmark ' + id, 'aria-hidden': 'true' }, mark),
        h('span', { class: 'app-fname' }, f.slice(cut + 1)), fsize(cut > 0 ? f.slice(0, cut) : ''),
        g.counts && g.counts[f] ? h('span', { class: 'app-counts ui-num' }, h('span', { class: 'add' }, `+${g.counts[f][0]}`), h('span', { class: 'del' }, `−${g.counts[f][1]}`)) : null));
    }
  };
  group('changed', 'Changed', g.changed, 'M');
  group('new', 'New', g.new, '+');
  group('deleted', 'Deleted', g.deleted, '−');
  kids.push(h('div', { class: 'app-fgroup' }, `Recent commits (${files.log.length})`));
  if (!files.log.length) kids.push(h('div', { class: 'app-fempty' }, 'No commits yet.'));
  for (const c of files.log) {
    kids.push(h('button', { class: 'app-frow commit', type: 'button', onclick: () => openCommit(c), 'aria-label': `Commit: ${c.subject}` },
      h('span', { class: 'app-fname' }, c.subject || '(no message)'),
      fsize(`${c.author} · ${ago(c.time * 1000)}`)));
  }
  return kids;
}

// ------------------------------------------------------------------ plan it with me
// The interview of the desktop app's Plan view, on the server: numbered questions and lines,
// answers typed by number ("4. your words") with type-ahead, a short Undo before each answer
// goes, and at the end the cards of the plan, which can be built card by card.
const UNDO_MS = 4000;
const CHOICES = ['Confirm', "Agent's call", 'Manual'];
const plan = {
  path: null, list: null, loaded: false, loadError: null, cur: null, mode: 'new', depth: null, idea: '',
  pending: null, sending: false, partial: '', error: null, focus: null, manual: null, changing: null,
  popup: { sel: 0, spot: null, closed: null }, tab: 'cards', archived: false, areaOpen: new Map(),
  cardOpen: new Set(), notice: '', poll: 0, followed: null, scrolled: 0, gen: 0, built: null, drag: null,
};
const shortText = (s, n) => { const t = String(s || '').replace(/\n/g, ' '); return t.length <= n ? t : t.slice(0, n) + '…'; };
const CARD_STATUS = { not_started: 'waiting', in_progress: 'running', needs_you: 'needsYou', done: 'ok' };
const CARD_ICON = { not_started: 'idle', in_progress: 'running', needs_you: 'person', done: 'ok' };

// `4. text`, `4: text` or `Q4. text` at the start of a line (as prism_core::plan::typed_item).
function typedItem(line) {
  let t = line.replace(/^\s+/, '').replace(/^\[+/, '');
  let q = false;
  if (/^[Qq]/.test(t)) { q = true; t = t.slice(1); }
  const m = t.match(/^\d+/);
  if (!m) return null;
  const end = m[0].length;
  if (t[end] === '.' && /\d/.test(t[end + 1] || '')) return null;
  const rest = t.slice(end).replace(/^\]+/, '');
  if (rest[0] !== ':' && rest[0] !== '.') return null;
  return { n: Number(m[0]), q, rest: rest.slice(1).trim() };
}

function resetPlan(path) {
  clearTimeout(plan.poll);
  if (plan.pending) clearInterval(plan.pending.timer);
  Object.assign(plan, {
    path, list: null, loaded: false, loadError: null, cur: null, depth: null, idea: '', pending: null, sending: false,
    partial: '', error: null, focus: null, manual: null, changing: null, popup: { sel: 0, spot: null, closed: null },
    tab: 'cards', archived: false, areaOpen: new Map(), cardOpen: new Set(), notice: '', followed: null, built: null,
  });
  plan.gen++;
}
async function openPlan() {
  if (!app.project) { resetPlan(null); noProject('plan', 'its plans'); return; }
  if (plan.path !== app.project) resetPlan(app.project);
  if (plan.wantMode) { plan.mode = plan.wantMode; plan.wantMode = null; plan.depth = null; plan.cur = null; plan.built = null; }
  renderPlan();
  if (rpc.up) await loadPlans();
}
async function loadPlans() {
  const path = plan.path;
  if (!path || !rpc.up) return;
  try {
    const [l] = await Promise.all([rpc.call('plan.list', { path }), choicesFor(path)]);
    if (path !== plan.path) return;
    plan.list = l; plan.loadError = null;
  } catch (e) {
    if (e.link || path !== plan.path) return;
    plan.loadError = e.type === 'not_initialised' ? null : "The plans couldn't be read.";
  }
  plan.loaded = true;
  if (plan.cur) await refreshPlan(); else if (app.tab === 'plan') renderPlan();
}
// Read the open plan again; while a turn or a build runs here or elsewhere, again in a moment.
async function refreshPlan() {
  if (!plan.cur || !rpc.up) return;
  const { path } = plan; const id = plan.cur.id; const gen = plan.gen;
  clearTimeout(plan.poll);
  try {
    const v = await rpc.call('plan.get', { path, plan: id });
    if (gen !== plan.gen || !plan.cur || plan.cur.id !== id) return;
    setCur(v);
  } catch (e) {
    if (e.link || gen !== plan.gen) return;
    if (e.type === 'not_found') { plan.cur = null; plan.built = null; toast('That plan is gone.'); }
  }
  if (app.tab === 'plan') renderPlan();
}
function setCur(v) {
  const was = plan.cur && plan.cur.build;
  plan.cur = v;
  clearTimeout(plan.poll);
  if ((v.busy && !plan.sending) || v.build.running) plan.poll = setTimeout(refreshPlan, v.build.running ? 1200 : 2000);
  if (was && was.running && !v.build.running && v.build.last) {
    plan.notice = buildEnd(v.build.last);
    // It stopped before a card on files nobody committed (an edit made while it ran).
    if (v.build.last.end === 'uncommitted') askCommitFirst(plan.path, 'plan', v.build.last.files, '', startBuild);
  }
}
function buildEnd(last) {
  return {
    finished: 'The build is finished: every card is done.',
    stopped: 'The build is stopped. Resume build carries on from the first card that is not done.',
    needs_you: 'Some cards need you; the rest are built. Retry, reopen or hold the red ones, then resume.',
    uncommitted: 'The build stopped before the next card: some files have changes nobody committed.',
    error: `The build could not run: ${last.error || ''}`,
  }[last.end] || '';
}
function planFailed(e, what) {
  if (e.link) { toast('Reconnecting. Try again in a moment.'); return; }
  const words = { not_signed_in: 'Claude is not signed in on the computer that runs Prism. Sign in there, then try again.', claude_missing: 'Claude is not installed on the computer that runs Prism.' };
  plan.error = { text: words[e.type] || what, details: words[e.type] ? null : e.message };
}

function renderPlan() {
  const view = $('#view-plan');
  if (!app.project) return noProject('plan', 'its plans');
  if (!plan.cur) { plan.built = null; if (app.planTitle) { app.planTitle = ''; crumbs(); } setKids(view, planHome()); return; }
  if (plan.built !== plan.cur.id + (plan.cur.finished ? ':done' : '')) {
    plan.built = plan.cur.id + (plan.cur.finished ? ':done' : '');
    setKids(view, h('div', { class: 'app-planview' },
      h('div', { class: 'app-planhead', id: 'plan-head' }),
      plan.cur.finished ? h('div', { class: 'app-planbody', id: 'plan-body' }) : null,
      plan.cur.finished ? null : h('div', { class: 'app-transcript app-planlog', id: 'plan-log', role: 'log', 'aria-label': 'Conversation' }),
      plan.cur.finished ? null : planComposer()));
  }
  planHead();
  if (plan.cur.finished) planBody(); else { planLog(); planBar(); }
}

// ---- the start screen
function planHome() {
  const l = plan.list;
  if (!plan.loaded) return h('div', { class: 'app-page' }, h('div', { class: 'ui-skeleton' }), h('div', { class: 'ui-skeleton' }));
  if (plan.loadError) return h('div', { class: 'app-page' }, errorBox(plan.loadError));
  // The folder's choices: a greyed-out one says why; the first one that can be made is the default.
  const usable = l.modes.filter((x) => x.enabled !== false);
  const mode = usable.find((x) => x.value === plan.mode) || usable[0] || l.modes[0];
  plan.mode = mode.value;
  const depth = plan.depth || mode.depth;
  const d = l.depths.find((x) => x.value === depth);
  const seg = (label, items, cur, f) => h('div', { class: 'app-seg app-planseg', role: 'group', 'aria-label': label },
    items.map((x) => h('button', { class: 'app-segbtn', type: 'button', 'aria-pressed': String(x.value === cur), 'aria-label': `${label}: ${x.label}`, 'aria-disabled': x.enabled === false ? 'true' : null,
      title: x.why || null, onclick: () => { if (x.enabled === false) { plan.error = { text: x.why }; renderPlan(); return; } plan.error = null; f(x.value); } }, x.label)));
  const importing = mode.value === 'import';
  const hint = { new: 'What do you want to build?', feature: 'Which feature should it get?', bug: 'What goes wrong?', import: 'A note for the agent (optional)' }[mode.value];
  const go = h('button', { class: 'ui-btn ui-btn-primary', type: 'button', id: 'plan-go', disabled: !importing && !plan.idea.trim(), onclick: startPlan }, importing ? 'Import' : 'Start planning');
  const greyed = l.modes.filter((x) => x.enabled === false);
  const appSized = mode.value === 'feature' && l.folder === 'planned';
  const idea = h('textarea', {
    class: 'ui-textarea', id: 'plan-idea', rows: '2', placeholder: hint, 'aria-label': hint.replace('?', ''), enterkeyhint: enterHint('go'),
    oninput: (e) => { plan.idea = e.target.value; go.disabled = !importing && !plan.idea.trim(); },
    onkeydown: (e) => { if (enterSends(e)) { e.preventDefault(); startPlan(); } },
  });
  idea.value = plan.idea;
  const earlier = (l.plans || []).map((p) => h('div', { class: 'app-planrow' },
    h('div', { class: 'app-planrow-main' }, h('span', { class: 'app-planrow-idea' }, shortText(p.idea, 60)),
      h('span', { class: 'app-planrow-state' }, p.building ? 'Building' : p.busy ? 'Waiting for the interviewer' : p.state)),
    h('button', { class: 'ui-btn', type: 'button', 'aria-label': `Resume ${shortText(p.idea, 30)}`, onclick: () => resumePlan(p.id) }, 'Resume')));
  return h('div', { class: 'app-page app-planhome' },
    h('p', { class: 'ui-secondary' }, 'Say what you want to build in one line. Prism asks about it area by area, shows a numbered draft of each, and ends with a spec and a list of tickets.'),
    seg('Plan mode', l.modes, mode.value, (v) => { plan.mode = v; plan.depth = null; plan.app = false; renderPlan(); }),
    greyed.map((x) => h('p', { class: 'ui-secondary app-plannote app-greyed' }, `${x.label} is greyed out: ${x.why}`)),
    mode.note ? h('p', { class: 'ui-secondary app-plannote' }, mode.note) : null,
    appSized ? h('label', { class: 'app-appsized' }, h('input', { type: 'checkbox', id: 'plan-app', checked: !!plan.app, onchange: (e) => { plan.app = e.target.checked; } }),
      h('span', {}, 'App-sized: a whole new app in this project (more areas, its own group on the Board)')) : null,
    importing ? h('label', { class: 'app-plandoc' }, h('span', { class: 'ui-secondary' }, 'A planning document (optional): a file in this project, like docs/ROADMAP.md'),
      h('input', { class: 'ui-input', id: 'plan-doc', type: 'text', placeholder: 'docs/ROADMAP.md', 'aria-label': 'Planning document', autocapitalize: 'none', autocomplete: 'off', spellcheck: 'false',
        value: plan.doc || '', oninput: (e) => { plan.doc = e.target.value; } })) : null,
    importing ? null : seg('Plan depth', l.depths, depth, (v) => { plan.depth = v; renderPlan(); }),
    d && !importing ? h('p', { class: 'ui-secondary app-plannote' }, d.note) : null,
    h('div', { class: 'app-box app-ideabox' }, idea,
      h('div', { class: 'app-composer-row' }, interviewerChip(), h('span', { class: 'grow' }), go)),
    plan.error ? errorBox(plan.error.text, plan.error.details) : null,
    earlier.length ? h('div', { class: 'app-planlist' }, h('div', { class: 'ui-menu-heading' }, 'Earlier plans'), earlier) : null);
}
function interviewerWords() {
  const l = plan.list || {};
  const c = models.byPath.get(plan.path);
  const m = c && l.model ? c.models.find((x) => x.value === l.model) : null;
  const name = !l.model ? 'Same as chat' : m ? pickWords(m) : l.model;
  return l.effort ? `${name} · ${EFFORT[l.effort] || l.effort}` : name;
}
function interviewerChip() {
  return h('button', { class: 'ui-btn ui-btn-quiet app-modelchip', type: 'button', 'aria-label': `Interviewer model and effort: ${interviewerWords()}`, onclick: interviewerSheet },
    h('span', { class: 'lbl' }, `Interviewer: ${interviewerWords()}`), h('span', { 'aria-hidden': 'true' }, '▾'));
}
// The interviewer's model and effort: saved in the project's settings ([plan] model, effort).
function interviewerSheet() {
  const c = models.byPath.get(plan.path);
  if (!c || !plan.list) { toast('Reconnecting. Try again in a moment.'); return; }
  const set = async (key, value) => {
    try { await rpc.call('settings.set', { path: plan.path, key, value }); } catch (e) { planFailed(e, "That setting couldn't be saved."); }
  };
  let harness = activeHarness(c, plan.list.model || c.model);
  const draw = () => {
    const l = plan.list;
    const list = c.models.filter((x) => x.value !== 'auto' && (!c.harnesses || x.harness === harness));
    const name = pickWords;
    const item = (on, label, caption, onclick) => h('button', { class: 'ui-menu-item app-choice', type: 'button', role: 'menuitemradio', 'aria-checked': String(on), onclick },
      h('span', { class: 'app-check-mark', 'aria-hidden': 'true' }, on ? '✓' : ''), h('span', { class: 'app-choice-main' }, h('span', {}, label), caption ? h('span', { class: 'app-choice-cap' }, caption) : null));
    const pickModel = async (v) => {
      const next = v ? list.find((x) => x.value === v) : c.models.find((x) => x.value === c.model) || c.models[0];
      await set('plan.model', v);
      const fit = l.effort ? nearestEffort(l.effort, next ? next.efforts : [], next && next.on_off) : null;
      if (l.effort && fit !== l.effort) {
        await set('plan.effort', fit || '');
        toast(fit ? `${next.name || next.label} doesn't take ${EFFORT[l.effort]}; effort is now ${EFFORT[fit]}.` : `${next ? next.name || next.label : 'It'} sets its own thinking.`);
      }
      await loadPlans(); draw();
    };
    const chatModel = c.models.find((x) => x.value === c.model) || c.models[0];
    const cur = l.model ? list.find((x) => x.value === l.model) : chatModel;
    const efforts = cur ? cur.efforts : [];
    setKids(body, 
      h('p', { class: 'ui-secondary' }, 'The model that asks you questions and writes the plan. A stronger one asks better questions.'),
      h('div', { class: 'ui-menu-heading' }, 'Model'),
      harnessPicker(c, plan.path, harness, 'Interviewer harness', (key) => { if (key) harness = key; draw(); }),
      h('div', { class: 'ui-menu', role: 'menu', 'aria-label': 'Interviewer model' },
        item(!l.model, 'Same as chat', chatModel ? (chatModel.value === 'auto' ? 'Auto' : name(chatModel)) : null, () => pickModel('')),
        list.map((x) => item(l.model === x.value, name(x), null, () => pickModel(x.value)))),
      efforts.length ? h('div', { class: 'ui-menu-heading' }, 'Effort') : null,
      efforts.length ? h('div', { class: 'ui-menu', role: 'menu', 'aria-label': 'Interviewer effort' },
        item(!l.effort, 'Same as chat', null, async () => { await set('plan.effort', ''); await loadPlans(); draw(); }),
        efforts.map((e) => item(l.effort === e, EFFORT[e] || e, null, async () => { await set('plan.effort', e); await loadPlans(); draw(); }))) : null,
      h('p', { class: 'ui-secondary' }, 'Applies from the next answer.'));
  };
  const body = h('div', { class: 'app-sheet-list' });
  draw();
  sheet('interviewer-sheet', 'Interviewer', body, [h('button', { class: 'ui-btn ui-btn-primary', type: 'button', onclick: () => { $('#interviewer-sheet').close(); renderPlan(); } }, 'Done')]);
}

async function startPlan() {
  const idea = plan.idea.trim();
  const mode = plan.mode;
  if ((!idea && mode !== 'import') || !plan.list || plan.sending) return;
  const depth = plan.depth || (plan.list.modes.find((x) => x.value === mode) || {}).depth;
  const app = !!plan.app && mode === 'feature';
  const doc = mode === 'import' ? (plan.doc || '').trim() : '';
  plan.idea = ''; plan.error = null; plan.app = false; plan.doc = '';
  // What the person said shows at once, with the interviewer at work.
  plan.cur = { id: '', idea, mode, busy: true, finished: null, messages: [{ agent: false, text: idea }], lines: [], items: [], last_lines: [], phase: 'questions',
    progress: { text: '0 lines confirmed', stage: '', unsettled_assumed: 0 }, cost: '', build: { running: false } };
  await turn('plan.start', { path: plan.path, idea, mode, depth, app, ...(doc ? { doc } : {}) });
}
async function resumePlan(id) {
  plan.error = null; plan.notice = '';
  try { setCur(await rpc.call('plan.get', { path: plan.path, plan: id })); } catch (e) { planFailed(e, "That plan couldn't be opened."); }
  plan.tab = 'cards';
  renderPlan();
  const box = $('#plan-answer');
  if (box && matchMedia('(pointer: fine)').matches) box.focus();
}
function leavePlan() {
  if (plan.pending) undoSend();
  plan.cur = null; plan.built = null; plan.error = null; plan.notice = ''; plan.changing = null; plan.focus = null;
  clearTimeout(plan.poll);
  renderPlan();
  loadPlans();
}
// One turn of the interview: the agent's words stream in, then the plan as the server saved it.
async function turn(method, params) {
  const gen = plan.gen;
  plan.sending = true; plan.partial = ''; plan.error = null;
  renderPlan();
  let r;
  try {
    r = await rpc.call(method, params, (m, p) => {
      if (m !== 'plan.text' || gen !== plan.gen) return;
      plan.partial += p.text;
      drawPartialPlan();
    });
  } catch (e) {
    if (gen !== plan.gen) return;
    plan.sending = false;
    planFailed(e, "The interviewer couldn't answer.");
    if (plan.cur && plan.cur.id) await refreshPlan(); else { plan.cur = null; renderPlan(); }
    return;
  }
  if (gen !== plan.gen) return;
  plan.sending = false; plan.partial = '';
  setCur(r.plan);
  if (r.error) plan.error = { text: r.error };
  plan.focus = null;
  renderPlan();
  const box = $('#plan-answer');
  if (box && matchMedia('(pointer: fine)').matches) box.focus();
}
function drawPartialPlan() {
  const log = $('#plan-log');
  if (!log) return;
  let el = $('#plan-partial');
  if (!el) { el = h('div', { class: 'app-msg assistant partial', id: 'plan-partial' }); log.append(el); }
  el.textContent = plan.partial;
  log.scrollTop = log.scrollHeight;
}

// ---- the plan's header: where it is, what it cost, the way back
function planHead() {
  const el = $('#plan-head');
  const p = plan.cur;
  const pr = p.progress;
  const busy = plan.sending || p.busy;
  const lines = (p.lines || []).length;
  const kids = [
    h('button', { class: 'ui-btn ui-btn-quiet app-round app-planback', type: 'button', 'aria-label': 'Save and leave', title: 'Plans', disabled: plan.sending, onclick: leavePlan }, icon('back')),
    h('div', { class: 'app-planhead-main' },
      h('span', { class: 'app-planprog' },
        pr.stage ? h('span', { class: 'ui-chip', 'data-status': 'waiting' }, pr.stage) : null,
        h('span', {}, pr.text),
        pr.unsettled_assumed ? h('span', { class: 'ui-chip', 'data-status': 'waiting' }, `${pr.unsettled_assumed} assumed, not settled`) : null,
        busy ? h('span', { class: 'ui-status', 'data-status': 'running' }, h('span', { class: 'ui-spinner', 'aria-hidden': 'true' }), 'Waiting for the interviewer') : null,
        p.cost ? h('span', { class: 'app-plancost ui-num' }, p.cost) : null)),
    !p.finished && lines ? h('button', { class: 'ui-btn app-planall', type: 'button', onclick: allLinesSheet }, `All lines (${lines})`) : null,
  ];
  setKids(el, ...kids.filter(Boolean));
  // The idea is the app bar's title now (one header, not two).
  if (app.planTitle !== shortText(p.idea, 40)) { app.planTitle = shortText(p.idea, 40); crumbs(); }
}
// Every line so far, by area, each area folded (the window's right-hand list).
function allLinesSheet() {
  const p = plan.cur;
  const areas = [];
  for (const l of p.lines) if (!areas.some((a) => a.n === l.area)) areas.push({ n: l.area, name: l.area_name });
  areas.sort((a, b) => a.n - b.n);
  const chip = (l) => (l.state === 'open' ? (l.assumed ? 'assumed' : 'open') : l.state === 'your_call' ? "agent's call" : l.state);
  sheet('all-lines', `All lines (${p.lines.length})`, h('div', { class: 'app-sheet-list' }, areas.map((a) => {
    const ls = p.lines.filter((l) => l.area === a.n);
    const done = ls.filter((l) => l.state === 'confirmed' || l.state === 'changed').length;
    return section(`area-${a.n}`, `${a.n}: ${a.name || 'Other'}`, `${done}/${ls.length}`, false,
      ls.map((l) => h('p', { class: 'app-allline' + (l.state === 'confirmed' || l.state === 'changed' ? ' settled' : '') }, `${l.id}. ${l.text} [${chip(l)}]`)));
  })));
}

// ---- the conversation
function lineChip(l) {
  if (l.state === 'open' && l.assumed) return h('span', { class: 'ui-chip', 'data-status': 'waiting' }, 'assumed');
  if (l.state === 'confirmed') return h('span', { class: 'ui-chip', 'data-status': 'ok' }, '✓ confirmed');
  if (l.state === 'changed') return h('span', { class: 'ui-chip', 'data-status': 'ok' }, 'changed');
  if (l.state === 'your_call') return h('span', { class: 'ui-chip', 'data-status': 'waiting' }, "agent's call");
  return null;
}
function lineRow(l, live, focused) {
  const tint = l.state === 'open' && l.assumed ? 'waiting' : (l.state === 'confirmed' || l.state === 'changed') ? 'ok' : null;
  const busy = plan.sending || plan.cur.busy || !!plan.pending;
  const kids = [h('div', { class: 'app-planline-top' }, h('span', { class: 'app-planline-n ui-num' }, `${l.id}.`), h('span', { class: 'app-planline-text' }, l.text), lineChip(l))];
  if (l.state === 'changed' && l.answer) kids.push(h('div', { class: 'app-planline-you' }, `You: ${l.answer}`));
  if (live) {
    kids.push(h('div', { class: 'app-planline-acts' },
      h('button', { class: 'ui-btn', type: 'button', disabled: busy, 'aria-label': `Confirm line ${l.id}`, onclick: () => answerLine(l.id, 'confirmed') }, 'Confirm'),
      h('button', { class: 'ui-btn', type: 'button', disabled: busy, 'aria-label': `Change line ${l.id}`, onclick: () => { plan.changing = { id: l.id, text: l.answer || '' }; planLog(); const i = $(`#change-${l.id}`); if (i) i.focus(); } }, 'Change'),
      h('button', { class: 'ui-btn', type: 'button', disabled: busy, 'aria-label': `Agent's call line ${l.id}`, onclick: () => answerLine(l.id, 'agents_call') }, "Agent's call")));
    if (plan.changing && plan.changing.id === l.id) {
      const use = h('button', { class: 'ui-btn ui-btn-primary', type: 'button', disabled: !plan.changing.text.trim(), onclick: () => useChange() }, 'Use this');
      kids.push(h('div', { class: 'app-fixrow' }, h('input', {
        class: 'ui-input', id: `change-${l.id}`, type: 'text', placeholder: 'What it should say', 'aria-label': `New text for line ${l.id}`, value: plan.changing.text, enterkeyhint: 'done',
        oninput: (e) => { plan.changing.text = e.target.value; use.disabled = !e.target.value.trim(); },
        onkeydown: (e) => { if (e.key === 'Enter') { e.preventDefault(); useChange(); } if (e.key === 'Escape') { plan.changing = null; planLog(); } },
      }), use));
    }
  }
  return h('div', { class: 'app-planline' + (focused ? ' focus' : ''), id: `pline-${l.id}`, 'data-status': tint }, kids);
}
async function answerLine(id, state, text) {
  try {
    setCur(await rpc.call('plan.answer', { path: plan.path, plan: plan.cur.id, line: id, state, text: text || '' }));
  } catch (e) { planFailed(e, "That answer couldn't be saved."); }
  renderPlan();
}
function useChange() {
  const c = plan.changing;
  if (!c || !c.text.trim()) return;
  plan.changing = null;
  answerLine(c.id, 'changed', c.text.trim());
}
function planMessages(p, live) {
  const out = [];
  const last = p.messages.map((m) => m.agent).lastIndexOf(true);
  const focus = plan.focus ? { n: plan.focus.n, q: plan.focus.q || p.phase === 'questions' } : null;
  const byId = new Map((p.lines || []).map((l) => [l.id, l]));
  p.messages.forEach((m, i) => {
    if (!m.agent) {
      if (m.note) out.push(h('div', { class: 'app-note' }, `Prism asked: ${shortText(m.text, 160)}`));
      else out.push(h('div', { class: 'app-msg user' }, m.text));
      return;
    }
    const kids = [];
    const isLive = live && i === last;
    for (const b of m.blocks) {
      if (b.kind === 'area') kids.push(h('div', { class: 'app-planarea' }, `Area ${b.n} of ${b.of}: ${b.name}`));
      else if (b.kind === 'line') {
        const l = byId.get(b.id);
        if (l) kids.push(lineRow(l, isLive, i === last && focus && !focus.q && focus.n === b.id));
      } else if (b.kind === 'prose') {
        for (const pl of b.lines) {
          const hit = i === last && focus && focus.q && pl.q === focus.n;
          kids.push(h('div', { class: 'app-planq' + (hit ? ' focus' : '') + (pl.text.trim() ? '' : ' gap'), 'data-q': pl.q === null ? null : String(pl.q) }, pl.text));
        }
      } else if (b.kind === 'done') {
        kids.push(h('div', { class: 'app-plandone-msg' }, h('strong', {}, 'DONE'), b.reason ? h('div', {}, `Reason: ${b.reason}`) : null,
          b.tickets !== null && b.tickets !== undefined ? h('div', {}, `${b.tickets} tickets`) : null));
      }
    }
    out.push(h('div', { class: 'app-planmsg' }, kids));
  });
  return out;
}
function planLog() {
  const log = $('#plan-log');
  if (!log) return;
  const p = plan.cur;
  const live = !plan.sending && !p.busy && !p.finished;
  const stick = log.scrollHeight - log.scrollTop - log.clientHeight < 80;
  const kids = planMessages(p, live);
  if (plan.error) kids.push(errorBox(plan.error.text, plan.error.details));
  setKids(log, ...kids);
  if (plan.sending) drawPartialPlan();
  const f = $('.app-planline.focus, .app-planq.focus', log);
  if (f && plan.scrollFocus) { f.scrollIntoView({ block: 'center' }); plan.scrollFocus = false; } else if (stick || plan.sending) log.scrollTop = log.scrollHeight;
}

// ---- the answer box: Enter sends after a short Undo; Shift+Enter or Ctrl+Enter adds a line
function planComposer() {
  const box = h('textarea', {
    class: 'ui-textarea', id: 'plan-answer', rows: '2', 'aria-label': 'Your answer', enterkeyhint: enterHint('send'), 'aria-controls': 'plan-ta',
    placeholder: 'Type your answer. To answer one, start with its number: 4. your wording',
    onkeydown: planKey, oninput: () => { growBox(box); planBar(); },
    onclick: () => planBar(), onkeyup: (e) => { if (e.key.startsWith('Arrow') || e.key === 'Home' || e.key === 'End') planBar(); },
  });
  box.addEventListener('focus', () => { keyboard(true); planBar(); });
  box.addEventListener('blur', () => setTimeout(() => { keyboard(isBox(document.activeElement)); if (document.activeElement !== box) closeTa(); }, 150));
  return h('form', { class: 'app-composer app-plancomposer', onsubmit: (e) => { e.preventDefault(); submitAnswer(); } },
    h('div', { class: 'app-slash app-planta ui-menu', id: 'plan-ta', role: 'listbox', 'aria-label': 'Suggestions', hidden: true }),
    h('div', { class: 'app-planbar', id: 'plan-bar' }),
    h('div', { class: 'app-box' }, box,
      h('div', { class: 'app-composer-row' }, h('span', { id: 'plan-chip' }), h('span', { class: 'grow' }),
        h('button', { class: 'app-sendbtn', type: 'submit', id: 'plan-send', 'aria-label': 'Send (Enter)', disabled: true }, icon('send')))),
    h('div', { class: 'app-hint' }, onScreenKeys() ? 'Return adds a line. Tap send to send.' : 'Enter sends. Shift+Enter or Ctrl+Enter adds a line. Tab takes the marked suggestion.'));
}
function growBox(box) {
  const cs = getComputedStyle(box);
  const line = parseFloat(cs.lineHeight) || parseFloat(cs.fontSize) * 1.4;
  const extra = parseFloat(cs.paddingTop) + parseFloat(cs.paddingBottom) + parseFloat(cs.borderTopWidth) + parseFloat(cs.borderBottomWidth);
  box.style.height = 'auto';
  box.style.height = Math.min(box.scrollHeight + 2, line * 4 + extra) + 'px';
}
// What the box offers now: the next open number on an empty line, the replies after "N.".
function taState() {
  const p = plan.cur;
  const box = $('#plan-answer');
  const text = box ? box.value.slice(0, box.selectionEnd) + box.value.slice(box.selectionEnd).split('\n')[0] : '';
  const all = box ? box.value : '';
  const lines = text.split('\n');
  const cur = lines[lines.length - 1];
  const items = p.items || [];
  const byId = new Map((p.lines || []).map((l) => [l.id, l]));
  const open = (n) => { const l = byId.get(n); return !l || l.state === 'open'; };
  const typed = new Set(all.split('\n').map(typedItem).filter((x) => x && !x.q).map((x) => x.n));
  const nextOpen = (extra) => { const i = items.find((x) => !typed.has(x.n) && x.n !== extra && (!x.line || open(x.n))); return i ? i.n : null; };
  const item = typedItem(cur);
  if (plan.manual !== null && (!item || item.n !== plan.manual)) plan.manual = null;
  const busy = plan.sending || p.busy || !!plan.pending;
  let sugg = null;
  if (busy) sugg = null;
  else if (!cur.trim()) { const n = nextOpen(null); sugg = n === null ? null : { kind: 'next', n }; }
  else if (item && item.rest === '' && plan.manual !== item.n) sugg = { kind: 'respond' };
  const head = text.length - cur.length;
  return { box, cur, item, sugg, head, nextOpen, items };
}
function closeTa() { const el = $('#plan-ta'); if (el) el.hidden = true; }
function taOpen(st) {
  const spot = st.sugg ? `${st.head}:${st.sugg.kind}:${st.sugg.n || ''}` : null;
  if (spot !== plan.popup.spot) { plan.popup.sel = 0; plan.popup.spot = spot; }
  if (!spot) plan.popup.closed = null;
  return !!spot && spot !== plan.popup.closed && document.activeElement === st.box;
}
function taLabels(st) { return st.sugg.kind === 'next' ? [`${st.sugg.n}.`] : CHOICES; }
function taDraw(st) {
  const el = $('#plan-ta');
  if (!el) return;
  if (!taOpen(st)) { el.hidden = true; st.box.removeAttribute('aria-activedescendant'); return; }
  const labels = taLabels(st);
  setKids(el, h('div', { class: 'ui-menu-heading', role: 'presentation' }, st.sugg.kind === 'next' ? 'Next number' : 'Reply'),
    ...labels.map((l, n) => h('div', {
      class: 'ui-menu-item app-slashitem', role: 'option', id: `ta-${n}`, 'aria-selected': String(n === plan.popup.sel), 'aria-label': `Suggestion ${l}`,
      onmousedown: (e) => e.preventDefault(), onclick: () => { plan.popup.sel = n; taTake(n); },
    }, h('span', { class: 'app-slashname' }, l))));
  el.hidden = false;
  st.box.setAttribute('aria-activedescendant', `ta-${plan.popup.sel}`);
}
function taTake(k) {
  const st = taState();
  if (!st.sugg) return;
  const box = st.box;
  const head = box.value.slice(0, st.head);
  const tail = box.value.slice(st.head + st.cur.length);
  let line;
  if (st.sugg.kind === 'next') line = `${st.sugg.n}. `;
  else {
    const n = st.item.n;
    const prefix = st.item.q ? `Q${n}` : String(n);
    if (k === 2) { line = `${prefix}. `; plan.manual = n; } else {
      line = `${prefix}. ${CHOICES[k]}`;
      const m = st.nextOpen(n);
      if (m !== null) line += `\n${m}. `;
    }
  }
  box.value = head + line + tail;
  const at = (head + line).length;
  box.setSelectionRange(at, at);
  plan.popup.sel = 0;
  growBox(box);
  box.focus();
  planBar();
}
function planKey(e) {
  if (e.isComposing) return;
  const st = taState();
  const shown = taOpen(st);
  const n = shown ? taLabels(st).length : 0;
  if (shown && e.key === 'ArrowDown') { e.preventDefault(); plan.popup.sel = (plan.popup.sel + 1) % n; taDraw(st); return; }
  if (shown && e.key === 'ArrowUp') { e.preventDefault(); plan.popup.sel = (plan.popup.sel + n - 1) % n; taDraw(st); return; }
  if (shown && e.key === 'Escape') { e.preventDefault(); plan.popup.closed = plan.popup.spot; taDraw(st); return; }
  if (shown && e.key === 'Tab' && !e.shiftKey) { e.preventDefault(); taTake(plan.popup.sel); return; }
  if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) { e.preventDefault(); e.target.setRangeText('\n', e.target.selectionStart, e.target.selectionEnd, 'end'); growBox(e.target); planBar(); return; }
  if (e.key === 'Enter' && !e.shiftKey && !e.altKey) {
    if (!shown && onScreenKeys()) return;
    e.preventDefault();
    const empty = !e.target.value.trim() && plan.cur.lines.some((l) => l.unsent && l.state !== 'open');
    if (shown && !empty) taTake(plan.popup.sel); else submitAnswer();
  }
  if (e.key === 'z' && (e.ctrlKey || e.metaKey) && plan.pending) { e.preventDefault(); undoSend(); }
}
// The row over the box: Confirm all, answers ready, the Undo of a sent answer, what is answered.
function planBar() {
  const bar = $('#plan-bar');
  const box = $('#plan-answer');
  if (!bar || !box || !plan.cur) return;
  const p = plan.cur;
  const busy = plan.sending || p.busy;
  const st = taState();
  if (st.item) {
    const now = { n: st.item.n, q: st.item.q };
    if (!plan.focus || plan.focus.n !== now.n || plan.focus.q !== now.q) { plan.focus = now; plan.scrollFocus = true; planLog(); }
  }
  taDraw(st);
  const kids = [];
  if (plan.pending) {
    const left = Math.max(0, Math.ceil((UNDO_MS - (Date.now() - plan.pending.at)) / 1000));
    kids.push(h('div', { class: 'app-planrowbar' }, h('span', { class: 'ui-status', 'data-status': 'running' }, h('span', { class: 'ui-spinner', 'aria-hidden': 'true' }), `Sending in ${left} s`),
      h('button', { class: 'ui-btn', type: 'button', onclick: undoSend }, 'Undo'), h('span', { class: 'ui-secondary' }, 'Undo puts your text back in the box.')));
  } else if (p.draft && !busy) {
    // An import's draft: answer lines to change it, or accept it as it is.
    const changes = p.lines.some((l) => l.unsent && l.state === 'changed');
    const g = p.import;
    kids.push(h('div', { class: 'app-planrowbar app-draftbar' },
      h('span', { class: 'ui-status', 'data-status': 'needsYou' }, icon('person'), `Draft: ${p.draft.built} built, ${p.draft.todo} to do`),
      h('button', { class: 'ui-btn ui-btn-primary', type: 'button', id: 'plan-accept', disabled: changes, onclick: acceptDraft }, 'Accept the draft'),
      changes ? h('span', { class: 'ui-secondary' }, 'Send your changes first; the agent puts them in the draft.')
        : h('details', { class: 'app-raw app-draftabout' }, h('summary', {}, 'Nothing is saved before you accept'),
          h('p', { class: 'ui-secondary' }, 'Answer lines by number to change the draft (7: change: To do: it only half works), then send; or accept it as it is.'),
          g ? h('p', { class: 'ui-secondary' }, `Read from ${g.listed} files; left out: ${g.skipped}.${g.no_issues ? ` Issues not read: ${g.no_issues}.` : ''}`) : null)));
  } else {
    const open = (p.last_lines || []).some((n) => { const l = p.lines.find((x) => x.id === n); return l && l.state === 'open'; });
    const unsent = p.lines.filter((l) => l.unsent && l.state !== 'open').length;
    if (open || unsent) {
      kids.push(h('div', { class: 'app-planrowbar' },
        open ? h('button', { class: 'ui-btn', type: 'button', disabled: busy, onclick: async () => {
          try { setCur(await rpc.call('plan.answer', { path: plan.path, plan: p.id, state: 'confirmed' })); } catch (e) { planFailed(e, "That answer couldn't be saved."); }
          renderPlan();
        } }, 'Confirm all open lines') : null,
        unsent ? h('span', { class: 'ui-secondary' }, unsent === 1 ? '1 answer ready to send' : `${unsent} answers ready to send`) : null));
    }
  }
  if (plan.focus && !plan.pending) {
    const q = plan.focus.q || p.phase === 'questions';
    const found = (p.items || []).find((i) => i.n === plan.focus.n && i.line !== q);
    kids.push(found ? h('div', { class: 'app-answering' }, h('strong', {}, `Answering ${q ? 'question' : 'line'} ${plan.focus.n}`), h('span', {}, shortText(found.text, 90)))
      : h('div', { class: 'app-answering' }, h('span', { class: 'ui-secondary' }, `There is no ${q ? 'question' : 'line'} ${plan.focus.n} in the last message`)));
  }
  setKids(bar, ...kids);
  bar.hidden = !kids.length;
  const chipEl = $('#plan-chip');
  if (chipEl) setKids(chipEl, interviewerChip());
  const can = !busy && !plan.pending && (box.value.trim() || p.lines.some((l) => l.unsent && l.state !== 'open'));
  $('#plan-send').disabled = !can;
  box.disabled = busy && !plan.pending;
  if (plan.pending) box.readOnly = true; else box.readOnly = false;
}
async function acceptDraft() {
  try { setCur(await rpc.call('plan.accept', { path: plan.path, plan: plan.cur.id })); } catch (e) { planFailed(e, "The draft couldn't be accepted."); }
  plan.built = null;
  renderPlan();
}
function submitAnswer() {
  const box = $('#plan-answer');
  const p = plan.cur;
  if (!box || plan.sending || p.busy || plan.pending) return;
  const text = box.value;
  if (!text.trim() && !p.lines.some((l) => l.unsent && l.state !== 'open')) return;
  closeTa();
  plan.pending = { text, at: Date.now(), timer: setInterval(() => {
    if (!plan.pending) return;
    if (Date.now() - plan.pending.at >= UNDO_MS) sendPending(); else planBar();
  }, 200) };
  plan.manual = null; plan.focus = null;
  planBar();
}
function undoSend() {
  if (!plan.pending) return;
  clearInterval(plan.pending.timer);
  const box = $('#plan-answer');
  if (box) { box.value = plan.pending.text; box.readOnly = false; }
  plan.pending = null;
  planBar();
  if (box) { box.focus(); box.setSelectionRange(box.value.length, box.value.length); growBox(box); }
}
function sendPending() {
  const pd = plan.pending;
  if (!pd) return;
  clearInterval(pd.timer);
  plan.pending = null;
  const box = $('#plan-answer');
  if (box) { box.value = ''; box.style.height = 'auto'; box.readOnly = false; }
  if (pd.text.trim()) plan.cur.messages.push({ agent: false, text: pd.text.trim() });
  turn('plan.send', { path: plan.path, plan: plan.cur.id, text: pd.text });
}

// ---- the finished plan: the summary, the cards and the build
function planBody() {
  const el = $('#plan-body');
  const p = plan.cur;
  const f = p.finished;
  const done = h('details', { class: 'app-plandone', 'data-status': 'ok' },
    h('summary', {}, h('span', { class: 'ui-status' }, icon('ok'), 'Plan done'), h('span', { class: 'app-sec-sum' }, `${f.tickets} tickets`)),
    h('div', { class: 'app-sec-body' }, h('p', {}, `${f.tickets} tickets. Saved: ${f.files.join(', ')}.`), h('p', { class: 'ui-secondary' }, f.note),
      f.reason ? h('p', { class: 'ui-secondary' }, `Why it is done: ${f.reason}`) : null));
  done.open = !p.cards_started;
  const seg = h('div', { class: 'app-seg', role: 'group', 'aria-label': 'Cards or conversation' },
    ['cards', 'conversation'].map((t) => h('button', { class: 'app-segbtn', type: 'button', 'aria-pressed': String(plan.tab === t), onclick: () => { plan.tab = t; planBody(); } }, t === 'cards' ? 'Cards' : 'Conversation')));
  const pos = $('#plan-scroll') ? $('#plan-scroll').scrollTop : 0;
  const scroll = h('div', { class: 'app-planscroll', id: 'plan-scroll', onscroll: () => { plan.scrolled = Date.now(); } });
  if (plan.tab === 'conversation') scroll.append(h('div', { class: 'app-planlog' }, planMessages(p, false)));
  else scroll.append(...cardsView());
  setKids(el, done, seg, commitFirstCard('plan'), plan.tab === 'cards' ? buildBar() : null, scroll);
  scroll.scrollTop = pos;
  followBuild();
}
function buildBar() {
  const c = plan.cur.cards;
  const b = plan.cur.build;
  const kids = [];
  if (b.running) {
    kids.push(h('span', { class: 'ui-status', 'data-status': 'running' }, h('span', { class: 'ui-spinner', 'aria-hidden': 'true' }), `Building: ${c.done} of ${c.total} cards done`));
    if (b.stopping) kids.push(h('span', { class: 'ui-secondary' }, 'Stopping…'));
    else {
      kids.push(h('button', { class: 'ui-btn', type: 'button', onclick: () => stopBuild(false) }, 'Stop after this card'),
        h('button', { class: 'ui-btn ui-btn-danger', type: 'button', onclick: () => stopBuild(true) }, 'Stop now'));
    }
  } else {
    kids.push(h('button', { class: 'ui-btn ui-btn-primary', type: 'button', disabled: !(c.can_build && c.total), onclick: startBuild }, c.started ? 'Resume build' : 'Build'));
    if (!c.can_build && c.total) kids.push(h('span', { class: 'ui-secondary' }, 'Every card is done.'));
    else kids.push(h('span', { class: 'ui-secondary ui-num' }, `${c.done} of ${c.total} cards done`));
  }
  kids.push(h('button', { class: 'ui-btn ui-btn-quiet', type: 'button', onclick: () => show('board') }, 'Open the Board'));
  if (c.has_archived || plan.archived) kids.push(h('button', { class: 'ui-btn ui-btn-quiet', type: 'button', onclick: () => { plan.archived = !plan.archived; planBody(); } }, plan.archived ? 'Hide archived' : 'Show archived'));
  return h('div', { class: 'app-buildbar' }, h('div', { class: 'app-buildrow' }, kids),
    plan.notice ? h('p', { class: 'app-plannotice', role: 'status' }, plan.notice) : null,
    c.build_note ? h('p', { class: 'ui-secondary' }, c.build_note) : null);
}
async function startBuild() {
  plan.notice = '';
  // The build starts only on committed files: the person commits theirs first, or cancels.
  await whenCommitted(plan.path, 'plan', async () => {
    try {
      await rpc.call('build.start', { path: plan.path, plan: plan.cur.id });
    } catch (e) { planFailed(e, "The build couldn't start."); plan.notice = plan.error ? plan.error.text : ''; plan.error = null; }
    await refreshPlan();
    const b = plan.cur && plan.cur.build;
    if (b && !b.running && b.last && b.last.end === 'uncommitted' && !commitFirst.path) askCommitFirst(plan.path, 'plan', b.last.files, '', startBuild);
  });
}
async function stopBuild(now) {
  if (now && !(await confirmIt('Stop the build now?', 'The card that is running stops and goes back to waiting. Resume build carries on later.', 'Stop now'))) return;
  try { await rpc.call('build.stop', { path: plan.path, plan: plan.cur.id, now }); } catch (e) { planFailed(e, "The build couldn't be stopped."); }
  await refreshPlan();
}
// The list follows the card that runs (and one that turns red) unless the person just scrolled.
function followBuild() {
  const p = plan.cur;
  if (!p.build.running || Date.now() - plan.scrolled < 4000) return;
  const cards = p.cards.cards;
  const run = Object.values(cards).find((c) => c.status === 'in_progress');
  const red = Object.values(cards).find((c) => c.status === 'needs_you' && !c.waiting_on);
  const key = run ? run.id : red ? `red:${red.id}` : null;
  if (!key || key === plan.followed) return;
  const el = $(`#card-${run ? run.id : red.id}`);
  if (el) { el.scrollIntoView({ block: 'center' }); plan.followed = key; }
}
const wide = () => matchMedia('(min-width: 600px) and (pointer: fine)').matches;
function cardsView() {
  const c = plan.cur.cards;
  const out = [];
  const areas = c.areas.map((a) => ({ ...a, cards: a.cards.filter((id) => plan.archived || !c.cards[id].archived) })).filter((a) => a.cards.length);
  if (!areas.length) out.push(h('p', { class: 'app-empty' }, 'No cards. Everything is archived, or the plan has no tickets.'));
  for (const a of areas) {
    if (!plan.areaOpen.has(a.n)) plan.areaOpen.set(a.n, !a.all_done);
    const open = plan.areaOpen.get(a.n);
    const st = CARD_STATUS[a.status];
    const row = h('div', { class: 'app-arearow', 'data-status': st, 'data-area': String(a.n) },
      h('button', { class: 'app-areamain', type: 'button', 'aria-expanded': String(open), 'aria-label': `Area ${a.name}`, onclick: () => { plan.areaOpen.set(a.n, !open); planBody(); } },
        h('span', { class: 'app-fcaret', 'aria-hidden': 'true' }, open ? '▾' : '▸'),
        h('span', { class: 'app-areaname' }, a.name),
        h('span', { class: 'app-areacount ui-num' }, `${a.done} of ${a.cards.length} done`),
        a.queued ? h('span', { class: 'ui-chip', 'data-status': 'waiting' }, `${a.queued} comment${a.queued === 1 ? '' : 's'} waiting`) : null,
        h('span', { class: 'ui-chip', 'data-status': st }, a.status_label)),
      h('button', { class: 'ui-btn ui-btn-quiet app-more-btn', type: 'button', 'aria-label': `Area actions ${a.name}`, onclick: () => areaSheet(a) }, icon('more')));
    dropTarget(row, a.n, null);
    out.push(row);
    if (open) for (const id of a.cards) out.push(cardRow(c.cards[id], a));
  }
  return out;
}
function cardRow(k, a) {
  const st = k.dropped || k.held ? 'waiting' : CARD_STATUS[k.status];
  const open = plan.cardOpen.has(k.id) || k.status === 'needs_you';
  const word = k.dropped ? 'Dropped' : k.held ? 'On hold' : k.status_label;
  const drag = k.status !== 'in_progress' && !k.dropped && wide();
  const grip = drag ? h('span', { class: 'app-grip', draggable: 'true', 'aria-label': `Drag ${k.id}`, title: 'Drag to move',
    ondragstart: (e) => { plan.drag = k.id; e.dataTransfer.setData('text/plain', k.id); e.dataTransfer.effectAllowed = 'move'; },
    ondragend: () => { plan.drag = null; for (const x of document.querySelectorAll('.drop-before,.drop-after')) x.classList.remove('drop-before', 'drop-after'); } }, '⠿') : null;
  const row = h('div', { class: 'app-cardrow' + (k.dropped ? ' dropped' : ''), id: `card-${k.id}`, 'data-status': st, 'data-card': k.id },
    h('div', { class: 'app-cardline' }, grip,
      h('button', { class: 'app-cardmain', type: 'button', 'aria-expanded': String(open), 'aria-label': `Card ${k.id} ${k.title}`, onclick: () => { if (plan.cardOpen.has(k.id)) plan.cardOpen.delete(k.id); else plan.cardOpen.add(k.id); planBody(); } },
        h('span', { class: 'app-cardicon' }, icon(CARD_ICON[k.status])),
        h('span', { class: 'app-cardid ui-num' }, k.id),
        h('span', { class: 'app-cardtitle' }, k.title)),
      h('span', { class: 'app-cardchips' },
        k.fix_of ? h('span', { class: 'ui-chip', 'data-status': 'needsYou' }, 'Fix') : null,
        k.queued ? h('span', { class: 'ui-chip', 'data-status': 'waiting' }, `${k.queued} comment${k.queued === 1 ? '' : 's'} waiting`) : null,
        k.next ? h('span', { class: 'ui-chip', 'data-status': 'ok' }, 'Next') : null,
        h('span', { class: 'ui-chip', 'data-status': st }, word)),
      h('button', { class: 'ui-btn ui-btn-quiet app-more-btn', type: 'button', 'aria-label': `Card actions ${k.id}`, onclick: () => cardSheet(k, a) }, icon('more'))),
    open ? cardDetails(k) : null);
  dropTarget(row, a.n, k.id);
  return row;
}
function cardDetails(k) {
  const line = (key, v) => (v && String(v).trim() ? h('p', {}, h('span', { class: 'app-cardkey' }, `${key}: `), v) : null);
  const more = (title, text) => (text && text.trim() ? h('details', { class: 'app-raw' }, h('summary', {}, title), h('pre', {}, text.trim())) : null);
  return h('div', { class: 'app-carddetail' },
    line('A tester', k.acceptance), line('Builds', k.spec), k.est_lines ? line('Size', `about ${k.est_lines} changed lines`) : null,
    line('What was wrong', k.fix_of),
    k.status === 'needs_you' ? h('p', { class: 'app-cardneed' }, `Needs you: ${k.reason}`) : null,
    k.status === 'needs_you' ? more('Show evidence', k.detail) : null,
    k.status === 'done' ? [line('Evidence', k.evidence), line('Commit', k.commit), more('Details', k.detail)] : null,
    k.comments.map((m) => line(m.rolled_in ? 'Comment (read)' : 'Comment (waiting)', m.text)));
}
// Drag a card that has not started by its grip (wide screens); the phone uses Move up / down.
function dropTarget(el, area, card) {
  el.addEventListener('dragover', (e) => {
    if (!plan.drag || plan.drag === card) return;
    e.preventDefault();
    const r = el.getBoundingClientRect();
    const before = card && e.clientY < r.top + r.height / 2;
    for (const x of document.querySelectorAll('.drop-before,.drop-after')) x.classList.remove('drop-before', 'drop-after');
    el.classList.add(before ? 'drop-before' : 'drop-after');
  });
  el.addEventListener('drop', (e) => {
    if (!plan.drag) return;
    e.preventDefault();
    const id = plan.drag; plan.drag = null;
    const r = el.getBoundingClientRect();
    let before = null;
    if (card) {
      if (e.clientY < r.top + r.height / 2) before = card;
      else {
        const a = plan.cur.cards.areas.find((x) => x.n === area);
        const i = a ? a.cards.indexOf(card) : -1;
        before = i >= 0 && i + 1 < a.cards.length ? a.cards[i + 1] : null;
      }
    }
    if (before === id) return;
    cardAct({ act: 'move_to', card: id, area, before });
  });
}
async function cardAct(a, quiet) {
  try {
    const r = await rpc.call('cards.act', { path: plan.path, plan: plan.cur.id, ...a });
    setCur(r.plan);
    if (r.notice) { plan.notice = r.notice; if (!quiet) toast(r.notice); }
  } catch (e) {
    if (e.link) { toast('Reconnecting. Try again in a moment.'); return false; }
    plan.notice = e.message; toast("That didn't work.");
    return false;
  }
  renderPlan();
  return true;
}
// The menu of a card or an area, as a bottom sheet (the window's right-click menu).
function menuSheet(id, title, rows) {
  const d = sheet(id, title, h('div', { class: 'ui-menu app-cardmenu', role: 'menu' }, rows.filter(Boolean).map(([label, enabled, why, f, danger]) => h('div', { class: 'app-menurow' },
    h('button', { class: 'ui-menu-item app-choice' + (danger ? ' danger' : ''), type: 'button', role: 'menuitem', disabled: !enabled, onclick: () => { d.close(); f(); } }, h('span', {}, label)),
    !enabled && why ? h('span', { class: 'app-choice-cap app-menuwhy' }, why) : null))));
  return d;
}
const RUNNING_WHY = 'This card is running. Stop it first to edit or move it.';
function cardSheet(k, a) {
  const c = plan.cur.cards;
  const s = k.status;
  const ns = s === 'not_started';
  const run = s === 'in_progress';
  const label = `${k.id} ${k.title}`;
  const building = plan.cur.build.running;
  menuSheet('card-menu', label, [
    ['Comment', true, '', () => textSheet('comment', `Comment on ${label}`, 'Say what you want changed or kept in mind. It waits and is read at the next natural break in the work; it never interrupts.', 'Your comment', 'Leave comment', (text) => cardAct({ act: 'comment', card: k.id, text, label }))],
    run ? ['Edit', false, RUNNING_WHY, null] : ['Edit', true, '', () => editSheet(k)],
    s === 'done' ? ['Show evidence', true, '', () => { plan.cardOpen.add(k.id); planBody(); $(`#card-${k.id}`).scrollIntoView({ block: 'center' }); }] : null,
    s === 'done' ? ['Reopen', true, '', () => reopenSheet(k)] : null,
    s === 'done' ? [k.archived ? 'Bring back from the archive' : 'Archive', true, '', () => cardAct({ act: 'archive', card: k.id, on: !k.archived })] : null,
    s === 'in_progress' ? ['Stop', building, 'Nothing is running on this card.', () => stopBuild(true)] : null,
    s === 'needs_you' ? ['Retry', true, '', () => cardAct({ act: 'retry', card: k.id })] : null,
    s === 'needs_you' ? ['Reopen with a note', true, '', () => reopenSheet(k)] : null,
    s === 'needs_you' ? ['Hold', true, '', () => cardAct({ act: 'hold', card: k.id, on: true })] : null,
    s === 'needs_you' ? ['Stop', true, '', () => cardAct({ act: 'stop_card', card: k.id })] : null,
    ns ? ['Do next', !k.next && !k.dropped, 'This card is already next.', () => cardAct({ act: 'do_next', card: k.id })] : null,
    run ? ['Move up', false, RUNNING_WHY, null] : ['Move up', k.can_up, 'It is first in its area.', () => cardAct({ act: 'move', card: k.id, step: -1 })],
    run ? ['Move down', false, RUNNING_WHY, null] : ['Move down', k.can_down, 'It is last in its area.', () => cardAct({ act: 'move', card: k.id, step: 1 })],
    ns ? [k.held ? 'Take off hold' : 'Hold', !k.dropped, '', () => cardAct({ act: 'hold', card: k.id, on: !k.held })] : null,
    ns ? ['Drop', !k.dropped, 'Already dropped.', () => cardAct({ act: 'drop', card: k.id })] : null,
    ns ? ['Split', k.can_split, 'Only a card over about 300 changed lines can be split.', () => proposeSheet('split', k, a)] : null,
    ns ? ['Mark done (I did it myself)', !k.dropped, '', () => cardAct({ act: 'mark_done', card: k.id })] : null,
    ['Add card here', true, '', () => proposeSheet('add', null, a)],
    ['Ask why', true, '', () => proposeSheet('why', k, a)],
  ]);
  void c;
}
function areaSheet(a) {
  const c = plan.cur.cards;
  const anyDone = a.cards.some((id) => c.cards[id].status === 'done' && !c.cards[id].archived);
  menuSheet('area-menu', a.name, [
    ['Add card here', true, '', () => proposeSheet('add', null, a)],
    ['Comment', true, '', () => textSheet('comment', `Comment on ${a.name}`, 'Say what you want changed or kept in mind. It waits and is read at the next natural break in the work; it never interrupts.', 'Your comment', 'Leave comment', (text) => cardAct({ act: 'comment', area: a.n, text, label: a.name }))],
    ['Ask why', true, '', () => proposeSheet('why', null, a)],
    ['Archive the done cards', anyDone, 'No card in this area is done yet.', () => cardAct({ act: 'archive_area', area: a.n })],
  ]);
}
// A sheet with one text box and one action (Comment, Reopen).
function textSheet(id, title, help, hint, verb, f) {
  const go = h('button', { class: 'ui-btn ui-btn-primary', type: 'button', disabled: true, onclick: async () => { const t = ta.value.trim(); if (!t) return; go.disabled = true; if (await f(t) !== false) d.close(); else go.disabled = false; } }, verb);
  const ta = h('textarea', { class: 'ui-textarea', rows: '4', placeholder: hint, 'aria-label': hint, oninput: () => { go.disabled = !ta.value.trim(); } });
  const d = sheet(`${id}-sheet`, title, h('div', { class: 'app-sheet-list' }, h('p', { class: 'ui-secondary' }, help), ta),
    [h('button', { class: 'ui-btn', type: 'button', onclick: () => d.close() }, 'Cancel'), go]);
  ta.focus();
}
function reopenSheet(k) {
  textSheet('reopen', `Reopen ${k.id}`, 'Say what is wrong. The card goes back to not started as a fix, and the fix gets its own check when it is built.', 'What is wrong', 'Reopen as a fix', (text) => cardAct({ act: 'reopen', card: k.id, text }));
}
function editSheet(k) {
  const field = (label, value, rows) => {
    const el = rows ? h('textarea', { class: 'ui-textarea', rows: String(rows), 'aria-label': label }) : h('input', { class: 'ui-input', type: 'text', 'aria-label': label });
    el.value = value || '';
    return [h('label', { class: 'ui-label' }, label), el];
  };
  const [tl, title] = field('Title', k.title);
  const [al, acc] = field('What a tester checks', k.acceptance, 3);
  const [sl, spec] = field('What it builds', k.spec, 3);
  const save = h('button', { class: 'ui-btn ui-btn-primary', type: 'button', onclick: async () => {
    if (!title.value.trim()) return;
    if (await cardAct({ act: 'edit', card: k.id, title: title.value, acceptance: acc.value, spec: spec.value }) !== false) d.close();
  } }, 'Save changes');
  title.addEventListener('input', () => { save.disabled = !title.value.trim(); });
  const d = sheet('edit-sheet', `Edit ${k.id}`, h('div', { class: 'app-sheet-list' }, h('p', { class: 'ui-secondary' }, k.status === 'not_started' ? 'This card has not started, so you can change it directly.' : 'Saving changes the card. A card that is already built or failed keeps its status until it is moved or reopened.'), tl, title, al, acc, sl, spec),
    [h('button', { class: 'ui-btn', type: 'button', onclick: () => d.close() }, 'Cancel'), save]);
}
// Ask why / Add card here / Split: a question to the interviewer's model; Add and Split change
// the plan only when the person agrees to the cards it proposes.
function proposeSheet(kind, k, a) {
  const title = kind === 'why' ? `Ask about ${k ? `${k.id} ${k.title}` : a.name}` : kind === 'add' ? `Add a card to ${a.name}` : `Split ${k.id}`;
  const help = { why: 'A question only: nothing in the plan changes.', add: 'Say what to add. Prism asks for the card, shows it, and adds it only when you agree.',
    split: 'The card is too big to review in one go. Prism asks for smaller pieces and splits it only when you agree.' }[kind];
  let result = null; let busy = false; let failed = null;
  const ta = kind === 'split' ? null : h('textarea', { class: 'ui-textarea', rows: kind === 'why' ? '2' : '3', 'aria-label': kind === 'why' ? 'Your question' : 'What should be added',
    placeholder: kind === 'add' ? 'What should be added?' : '', oninput: () => draw() });
  if (ta && kind === 'why') ta.value = k ? 'Why is this card here?' : 'Why is this area here?';
  const out = h('div', { class: 'app-propose' });
  const askBtn = h('button', { class: 'ui-btn' + (kind === 'why' ? ' ui-btn-primary' : ''), type: 'button', onclick: () => ask() });
  const apply = kind === 'why' ? null : h('button', { class: 'ui-btn ui-btn-primary', type: 'button', onclick: async () => {
    const ok = kind === 'add' ? await cardAct({ act: 'add', area: a.n, cards: result.cards }) : await cardAct({ act: 'split', card: k.id, cards: result.cards });
    if (ok !== false) d.close();
  } }, kind === 'add' ? 'Add the card' : 'Split into these pieces');
  const draw = () => {
    setKids(out);
    if (busy) out.append(h('p', { class: 'ui-secondary' }, h('span', { class: 'ui-spinner', 'aria-hidden': 'true' }), ' ', kind === 'why' ? 'Waiting for the answer.' : kind === 'add' ? 'Waiting for the proposal.' : 'Waiting for the pieces.'));
    else if (failed) out.append(errorBox("The interviewer couldn't answer.", failed));
    else if (result) {
      out.append(h('div', { class: 'app-msg assistant md' }, markdown(result.text)));
      for (const c of result.cards) out.append(h('div', { class: 'app-proposed' }, h('strong', {}, `${kind === 'split' ? 'Piece' : 'New card'}: ${c.title}`), c.acceptance ? h('p', { class: 'ui-secondary' }, c.acceptance) : null));
    }
    askBtn.textContent = kind === 'why' ? (result ? 'Ask again' : 'Ask') : (result || failed ? 'Propose again' : kind === 'split' ? 'Ask for pieces' : 'Propose a card');
    askBtn.disabled = busy || (ta && !ta.value.trim());
    if (apply) apply.disabled = busy || !result || (kind === 'add' ? !result.cards.length : result.cards.length < 2);
  };
  const ask = async () => {
    busy = true; failed = null; result = null; draw();
    try {
      result = await rpc.call('cards.ask', { path: plan.path, plan: plan.cur.id, kind, card: k ? k.id : null, area: a ? a.n : 0, text: ta ? ta.value : '' });
    } catch (e) { failed = e.link ? 'The connection dropped. Try again.' : e.message; }
    busy = false;
    if (d.open) draw();
  };
  const d = sheet('propose-sheet', title, h('div', { class: 'app-sheet-list' }, h('p', { class: 'ui-secondary' }, help), ta, out),
    [h('button', { class: 'ui-btn', type: 'button', onclick: () => d.close() }, kind === 'why' ? 'Close' : 'Cancel'), askBtn, apply].filter(Boolean));
  d.addEventListener('close', () => { if (result || kind !== 'why') refreshPlan(); });
  draw();
  if (kind === 'split') ask();
  else if (ta) ta.focus();
}

// ------------------------------------------------------------------ add a project
// A folder on this computer, picked in a folder browser (folders only, inside the home folder
// and the server's root) or typed; set up for Prism when it is not yet, then planned or chatted.
const folders = { at: null, list: null, error: null, likely: null, cloning: false };
// Likely projects (folders with .git or .prism under the projects folders) and a git address to
// clone, above the folder browser.
function likelyBox(close) {
  // Folded to one row when nothing new was found, and always on a phone, so the folder browser
  // keeps its room.
  const box = h('details', { class: 'app-likely' });
  const list = h('div', { class: 'app-likelybody' });
  const url = h('input', { class: 'ui-input', type: 'text', id: 'clone-url', placeholder: 'Or clone: https://github.com/you/app.git', 'aria-label': 'Git address to clone', autocapitalize: 'off', autocomplete: 'off', enterkeyhint: 'go',
    onkeydown: (e) => { if (e.key === 'Enter' && url.value.trim()) { e.preventDefault(); cloneIt(); } } });
  const go = h('button', { class: 'ui-btn', type: 'button', id: 'clone-go', onclick: () => cloneIt() }, 'Clone');
  const cloneIt = async () => {
    const u = url.value.trim();
    if (!u || folders.cloning) return;
    folders.cloning = true; go.disabled = true; go.textContent = 'Cloning…';
    let r;
    try { r = await rpc.call('projects.clone', { url: u }); } catch (e) {
      folders.cloning = false; go.disabled = false; go.textContent = 'Clone';
      toast(e.link ? 'Reconnecting. Try again in a moment.' : e.message || "It couldn't be cloned.");
      return;
    }
    folders.cloning = false;
    close();
    await loadProjects();
    toast(`${r.name} added`); setProject(r.path); renderNav(); show('chat');
  };
  const draw = () => {
    const l = folders.likely;
    const rows = (l ? l.projects : []).filter((x) => !app.projects.some((p) => p.path === x.path)).map((x) => h('button', { class: 'app-frow app-folder', type: 'button', 'aria-label': `Project ${x.name}`, onclick: () => addFolder(x.path) },
      h('span', { class: 'app-fileicon', 'aria-hidden': 'true' }, icon('files')), h('span', { class: 'app-fname' }, x.name),
      x.prism ? h('span', { class: 'ui-chip', 'data-status': 'ok' }, 'Prism') : x.git ? h('span', { class: 'ui-chip' }, 'Git') : null, h('span', { class: 'grow' }), h('span', { class: 'app-fcaret', 'aria-hidden': 'true' }, '+')));
    if (l && !box.dataset.seen) { box.dataset.seen = '1'; box.open = rows.length > 0 && !matchMedia('(max-width: 599px)').matches; }
    setKids(list, 
      !l ? h('div', { class: 'ui-skeleton' }) : rows.length ? h('div', { class: 'app-folderlist app-likelylist', role: 'list', 'aria-label': 'Likely projects' }, rows) : h('div', { class: 'app-fempty' }, 'No other projects found there.'),
      h('div', { class: 'app-fixrow' }, url, go));
    setKids(box, h('summary', { class: 'app-likelysum' }, l ? `Projects found (${rows.length}), or clone one` : 'Projects found, or clone one'), list);
  };
  (async () => { try { folders.likely = await rpc.call('projects.likely', {}); } catch (e) { folders.likely = { projects: [] }; } draw(); })();
  draw();
  return box;
}
function addProjectSheet() {
  const body = h('div', { class: 'app-sheet-list app-folders' });
  const likely = likelyBox(() => { const d = $('#add-project'); if (d) d.close(); });
  const typed = h('input', { class: 'ui-input', type: 'text', placeholder: 'Or type a path, like ~/projects/shop', 'aria-label': 'Folder path', autocapitalize: 'off', autocomplete: 'off', enterkeyhint: 'go',
    onkeydown: (e) => { if (e.key === 'Enter' && typed.value.trim()) { e.preventDefault(); addFolder(typed.value.trim()); } } });
  const open = h('button', { class: 'ui-btn', type: 'button', onclick: () => { if (typed.value.trim()) addFolder(typed.value.trim()); } }, 'Open');
  // Where you are, as tappable folders; a long path scrolls sideways and shows its end.
  const crumbs = h('nav', { class: 'app-fcrumbs', 'aria-label': 'Where you are' });
  // The filter narrows this folder's list as you type; Esc or the clear button closes it.
  const find = h('button', { class: 'ui-btn ui-btn-quiet app-findbtn', type: 'button', 'aria-label': 'Find a folder', 'aria-expanded': 'false', onclick: () => (filter.hidden ? openFilter() : closeFilter()) }, icon('search'));
  const q = h('input', { class: 'ui-input', type: 'text', placeholder: 'Filter folders', 'aria-label': 'Filter folders', autocapitalize: 'off', autocomplete: 'off', autocorrect: 'off', spellcheck: 'false', enterkeyhint: 'go',
    oninput: () => narrow(),
    onkeydown: (e) => {
      if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); escAt = Date.now(); closeFilter(); }
      if (e.key === 'Enter') { e.preventDefault(); const hit = shownRows(); if (hit.length === 1) hit[0].click(); }
    } });
  const filter = h('div', { class: 'app-filter', hidden: true }, q,
    h('button', { class: 'ui-btn ui-btn-quiet', type: 'button', 'aria-label': 'Clear the filter', onclick: () => closeFilter() }, icon('close')));
  let escAt = 0;
  const openFilter = () => { filter.hidden = false; find.setAttribute('aria-expanded', 'true'); q.focus(); };
  const closeFilter = () => { q.value = ''; filter.hidden = true; find.setAttribute('aria-expanded', 'false'); narrow(); };
  const listEl = h('div', { class: 'app-folderlist', role: 'list', 'aria-label': 'Folders' });
  // Start a new project in the folder being browsed: a name, then App or Just chat.
  const newBox = h('div', { class: 'app-newproj' });
  let newOpen = false; let newKind = 'app'; let creating = false;
  const drawNew = () => {
    newBtn.hidden = newOpen;
    if (!newOpen) { setKids(newBox); return; }
    const kinds = [['app', 'App', 'plan and build something'], ['chat', 'Just chat', 'a place to talk things over']];
    setKids(newBox,
      h('div', { class: 'app-fixrow' }, nameIn),
      h('div', { class: 'app-kinds', role: 'radiogroup', 'aria-label': 'What kind of project' }, kinds.map(([k, label, hint]) => h('label', { class: 'app-kind' },
        h('input', { type: 'radio', name: 'new-kind', value: k, checked: newKind === k, onchange: () => { newKind = k; } }),
        h('span', {}, h('b', {}, label), ` — ${hint}`)))),
      newErr,
      h('div', { class: 'app-fixrow app-newbtns' },
        h('button', { class: 'ui-btn', type: 'button', onclick: () => { newOpen = false; newErr.hidden = true; nameIn.value = ''; drawNew(); } }, 'Cancel'),
        h('button', { class: 'ui-btn ui-btn-primary', type: 'button', id: 'new-create', onclick: () => createIt() }, 'Create')));
  };
  // On the row of the path field, so a short screen keeps its room; the form opens above it.
  const newBtn = h('button', { class: 'ui-btn', type: 'button', id: 'new-project', onclick: () => { newOpen = true; drawNew(); nameIn.focus(); } }, 'New project');
  const nameIn = h('input', { class: 'ui-input', type: 'text', id: 'new-name', placeholder: 'Name, like shop', 'aria-label': 'Name of the new project', autocapitalize: 'off', autocomplete: 'off', autocorrect: 'off', spellcheck: 'false', enterkeyhint: 'done',
    oninput: () => { newErr.hidden = true; },
    onkeydown: (e) => { if (e.key === 'Enter' && nameIn.value.trim()) { e.preventDefault(); createIt(); } } });
  const newErr = h('p', { class: 'app-newerr', role: 'alert', hidden: true });
  const createIt = async () => {
    const name = nameIn.value.trim();
    if (!name || creating || !folders.list) return;
    creating = true; newErr.hidden = true;
    let r;
    try { r = await rpc.call('projects.create', { parent: folders.list.path, name, kind: newKind }); } catch (e) {
      creating = false;
      if (e.link) { toast('Reconnecting. Try again in a moment.'); return; }
      newErr.textContent = e.message || "The project couldn't be made."; newErr.hidden = false;
      return;
    }
    creating = false;
    $('#add-project').close();
    nameIn.value = '';
    await loadProjects();
    navShow(false);
    setProject(r.path);
    if (newKind === 'chat') { show('chat'); await openChat(); newChat(); return; }
    plan.wantMode = 'import'; show('plan');
  };
  drawNew();
  let rows = []; let upRow = null; let none = null;
  const shownRows = () => rows.filter((r) => !r.hidden);
  const narrow = () => {
    const s = q.value.trim().toLowerCase();
    for (const r of rows) r.hidden = !!s && !r.dataset.name.toLowerCase().includes(s);
    if (upRow) upRow.hidden = !!s;
    if (none) none.hidden = !(s && rows.length && !shownRows().length);
  };
  const draw = () => {
    const l = folders.list;
    if (folders.error) { setKids(body, likely, errorBox(folders.error), h('div', { class: 'app-fixrow' }, typed, open)); return; }
    if (!l) { setKids(body, likely, h('div', { class: 'ui-skeleton' })); return; }
    rows = l.dirs.map((x) => h('button', { class: 'app-frow app-folder', type: 'button', 'aria-label': `Folder ${x.name}`, 'data-name': x.name, onclick: () => browse(x.path) },
      h('span', { class: 'app-fileicon', 'aria-hidden': 'true' }, icon('files')), h('span', { class: 'app-fname' }, x.name),
      x.prism ? h('span', { class: 'ui-chip', 'data-status': 'ok' }, 'Prism') : null, h('span', { class: 'grow' }), h('span', { class: 'app-fcaret', 'aria-hidden': 'true' }, '›')));
    const cs = l.crumbs && l.crumbs.length ? l.crumbs : [{ name: l.name, path: l.path }];
    const up = cs.length > 1 ? cs[cs.length - 2].name : '';
    upRow = l.parent ? h('button', { class: 'app-frow app-folder app-up', type: 'button', 'aria-label': 'Up one folder', title: up ? `Up to ${up}` : 'Up one folder', onclick: () => browse(l.parent) },
      h('span', { class: 'app-fileicon', 'aria-hidden': 'true' }, icon('up')), h('span', { class: 'app-fname' }, '..'), up ? h('span', { class: 'app-vsub' }, up) : null) : null;
    none = h('div', { class: 'app-fempty', hidden: true }, 'No folders match');
    setKids(listEl, upRow, ...rows, rows.length ? none : h('div', { class: 'app-fempty' }, 'No folders in here.'));
    setKids(crumbs, ...cs.flatMap((c, i) => {
      const last = i === cs.length - 1;
      const el = last ? h('span', { class: 'app-fcrumb', 'aria-current': 'page' }, c.name)
        : h('button', { class: 'app-fcrumb', type: 'button', onclick: () => browse(c.path) }, c.name);
      return i ? [h('span', { class: 'app-fcrumbsep', 'aria-hidden': 'true' }, '›'), el] : [el];
    }));
    setKids(body, likely,
      h('div', { class: 'app-chips', role: 'group', 'aria-label': 'Places' }, l.roots.map((r) => h('button', { class: 'ui-btn app-chip', type: 'button', 'aria-pressed': String(l.path === r.path), onclick: () => browse(r.path) }, r.name))),
      h('div', { class: 'app-folderhead' }, crumbs, find),
      filter,
      listEl,
      l.cut ? h('div', { class: 'app-fempty' }, 'Only the first 2000 folders are shown.') : null,
      newBox,
      h('div', { class: 'app-fixrow' }, typed, open, newBtn));
    // A new folder: the filter stays open but empty, and the list starts at its top.
    q.value = '';
    narrow();
    listEl.scrollTop = 0;
    crumbs.scrollLeft = crumbs.scrollWidth;
    add.textContent = 'Add this folder';
    add.setAttribute('aria-label', `Add this folder: ${l.name}`);
  };
  const browse = async (path) => {
    folders.error = null;
    try { folders.list = await rpc.call('fs.dirs', path ? { path } : {}); folders.at = folders.list.path; } catch (e) { if (e.link) { toast('Reconnecting. Try again in a moment.'); return; } folders.error = e.type === 'bad_path' ? `That folder can't be opened: ${e.message}` : "The folders couldn't be read."; }
    draw();
  };
  const add = h('button', { class: 'ui-btn ui-btn-primary', type: 'button', onclick: () => { if (folders.list) addFolder(folders.list.path); } }, 'Add this folder');
  const d = sheet('add-project', 'Add a project', body, [h('button', { class: 'ui-btn', type: 'button', onclick: () => $('#add-project').close() }, 'Cancel'), add]);
  // Esc closes an open filter first, never the sheet with it.
  d.addEventListener('cancel', (e) => { if (!filter.hidden || Date.now() - escAt < 500) { e.preventDefault(); closeFilter(); } });
  draw();
  browse(folders.at);
}
async function addFolder(path) {
  let r;
  try { r = await rpc.call('projects.add', { path }); } catch (e) {
    if (e.link) { toast('Reconnecting. Try again in a moment.'); return; }
    toast(e.type === 'bad_path' ? "That folder can't be added. It must be in your home folder." : "That folder couldn't be added.");
    return;
  }
  const d = $('#add-project');
  if (d) d.close();
  await loadProjects();
  // Set up already by the server (a folder it cannot write in shows the banner instead).
  toast(`${r.name} added`); setProject(r.path); renderNav(); show('chat');
}
// Take a project off the list, and say what happens to its folder: left as it is (the default),
// moved to the trash, or deleted for good (asked again, naming the folder).
function removeProject(p) {
  const pick = (value, label, sub) => h('label', { class: 'app-radio' },
    h('input', { type: 'radio', name: 'remove-folder', value, checked: value === 'keep' }),
    h('span', {}, h('span', {}, label), h('span', { class: 'app-choice-cap' }, sub)));
  const body = h('div', { class: 'app-sheet-list' },
    h('p', {}, `What should happen to the folder ${p.name}?`),
    h('div', { role: 'radiogroup', 'aria-label': 'The folder', class: 'app-radios' },
      pick('keep', 'Leave the folder as it is', 'Only the list changes. You can add it again any time.'),
      pick('trash', 'Move the folder to the trash', 'You can get it back from the trash.'),
      pick('delete', 'Delete the folder permanently', 'The folder and every file in it are gone for good.')));
  const go = async () => {
    const folder = d.querySelector('input[name=remove-folder]:checked')?.value || 'keep';
    d.close();
    if (folder === 'delete' && !(await confirmIt(`Delete ${p.name} permanently?`, `The folder ${p.path} and every file in it will be deleted. This can't be undone.`, 'Delete permanently'))) return;
    try { await rpc.call('projects.remove', { path: p.path, folder }); } catch (e) { toast(e.link ? 'Reconnecting. Try again in a moment.' : e.message || "It couldn't be removed."); return; }
    toast(folder === 'trash' ? `${p.name} moved to the trash` : folder === 'delete' ? `${p.name} deleted` : 'Removed from the list');
    app.summaries.delete(p.path);
    if (app.project === p.path) setProject('');
    await loadProjects();
    if (app.tab === 'home') renderHome();
    if (!$('#nav').hidden) renderNav();
  };
  const d = sheet('remove-project', `Remove ${p.name} from the list`, body, [
    h('button', { class: 'ui-btn', type: 'button', onclick: () => d.close() }, 'Cancel'),
    h('button', { class: 'ui-btn ui-btn-danger', type: 'button', onclick: go }, 'Remove')]);
}
// A long press (touch) or a right-click (mouse) on a project in the menu: Remove.
function projectPress(btn, p) {
  let timer = 0; let fired = false; let x = 0; let y = 0;
  btn.addEventListener('touchstart', (e) => {
    const t = e.touches[0]; x = t.clientX; y = t.clientY; fired = false;
    clearTimeout(timer);
    timer = setTimeout(() => { timer = 0; fired = true; removeProject(p); }, 500);
  }, { passive: true });
  btn.addEventListener('touchmove', (e) => { const t = e.touches[0]; if (t && Math.hypot(t.clientX - x, t.clientY - y) > 10) { clearTimeout(timer); timer = 0; } }, { passive: true });
  const end = (e) => { clearTimeout(timer); timer = 0; if (fired && e.cancelable) e.preventDefault(); };
  btn.addEventListener('touchend', end);
  btn.addEventListener('touchcancel', end);
  // The tap that ends a long press does not open the project.
  btn.addEventListener('click', (e) => { if (fired) { fired = false; e.stopImmediatePropagation(); e.preventDefault(); } }, true);
  btn.addEventListener('contextmenu', (e) => { e.preventDefault(); if (fired || timer || $('#remove-project')) return; removeProject(p); });
  return btn;
}
// A chat project becomes an app: the kind is cleared, then Plan offers what it offers for the folder.
async function startApp(path) {
  try { await rpc.call('projects.kind', { path, kind: 'app' }); } catch (e) { toast(e.link ? 'Reconnecting. Try again in a moment.' : "It couldn't be changed."); return; }
  await loadProjects();
  setProject(path);
  plan.wantMode = 'import';
  show('plan');
}
function projectSheet(s) {
  menuSheet('project-menu', s.name, [
    s.kind === 'chat' ? ['Start an app here', true, '', () => startApp(s.path)] : null,
    s.setup === false ? ['Try setting it up again', true, '', () => { setProject(s.path); retrySetup(); }] : null,
    s.kind === 'chat' ? null : ['Plan it with me', s.state !== 'missing', '', () => { setProject(s.path); plan.wantMode = 'new'; show('plan'); }],
    ['Remove from the list', true, '', () => removeProject(s), true],
  ]);
}

// ------------------------------------------------------------------ start
buildTabs();
$('#nav-open').addEventListener('click', () => navShow($('#nav').hidden));
$('#chat-more').addEventListener('click', chatActions);
$('#crumbs').addEventListener('click', () => navShow(true));
$('#nav-scrim').addEventListener('click', () => navShow(false));
addEventListener('keydown', (e) => { if (e.key === 'Escape' && !$('#nav').hidden) navShow(false); });
syncThemeColor();
matchMedia('(prefers-color-scheme: dark)').addEventListener('change', syncThemeColor);
$('#side-open').addEventListener('click', () => sideShow($('#side').hidden));
$('#side-scrim').addEventListener('click', () => sideShow(false));
addEventListener('keydown', (e) => { if (e.key === 'Escape' && !$('#side').hidden) sideShow(false); });
$('#stop-keep').addEventListener('click', () => $('#confirm-stop').close());
$('#stop-yes').addEventListener('click', stopNow);
rpc.onUp(async () => {
  await loadProjects();
  // Messages of chats left while the link was down go to their own sessions now.
  for (const box of away.keys()) deliver(box);
  if (chat.path) { loadChoices(); await join(); status(); }
  if (app.tab === 'runs') runsReconnected();
  if (app.tab === 'files' && files.path) openFiles();
  if (app.tab === 'settings') { loadSettings(); loadRemote(); loadNotif(); loadFallback(); loadModelServers(); loadDocModels(); }
  if (app.wantOpen) { const w = app.wantOpen; app.wantOpen = null; await openTarget(w); }
  if (app.wantShare) { const w = app.wantShare; app.wantShare = null; await takeShare(w); }
  if (app.tab === 'plan') { models.byPath.delete(plan.path); loadPlans(); }
  if (app.tab === 'board' && typeof loadBoard === 'function') loadBoard();
});
rpc.onDown(() => { status(); watched.clear(); });
setInterval(() => { if (rpc.up && app.tab === 'home' && !document.hidden) loadProjects(); }, 10000);
// Opened from a notification (`/?open=...`): go there once connected, and keep the address plain.
if (new URLSearchParams(location.search).get('open')) {
  app.wantOpen = location.href;
  history.replaceState(null, '', '/');
}
// Opened by the Share sheet (`/?share=ID`): the sheet that asks which chat comes once connected.
if (new URLSearchParams(location.search).get('share')) {
  app.wantShare = new URLSearchParams(location.search).get('share');
  history.replaceState(null, '', '/');
}
if (window.isSecureContext && 'serviceWorker' in navigator) {
  navigator.serviceWorker.register('/sw.js').catch(() => {});
  navigator.serviceWorker.addEventListener('message', (e) => {
    if (!e.data || e.data.type !== 'open') return;
    if (rpc.up) openTarget(e.data.url); else app.wantOpen = e.data.url;
  });
}
show(app.tab);
setLink('Connecting…');
rpc.connect();
