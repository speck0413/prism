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
};
const icon = (name, cls = 'app-icon') =>
  h('span', { class: 'app-icon-wrap', 'aria-hidden': 'true', html: `<svg class="${cls}" viewBox="0 0 24 24">${ICONS[name]}</svg>` });
const usd = (v) => '$' + (Math.round((v || 0) * 100) / 100).toFixed(2);
function ago(ms) {
  const s = Math.max(0, (Date.now() - ms) / 1000);
  if (s < 45) return 'just now';
  if (s < 3600) return `${Math.max(1, Math.floor(s / 60))} min ago`;
  if (s < 86400) return `${Math.floor(s / 3600)} h ago`;
  const d = Math.floor(s / 86400);
  return `${d} day${d === 1 ? '' : 's'} ago`;
}
const newCid = () => 'w' + Date.now().toString(36) + Math.random().toString(36).slice(2, 8);
function toast(text) {
  const t = h('div', { class: 'ui-toast' }, text);
  $('#toasts').append(t);
  setTimeout(() => t.remove(), 3000);
}

// ------------------------------------------------------------------ the connection
// One WebSocket, reconnected with a pause that starts at 0.5 s and doubles up to 8 s. Calls made
// while it is down fail at once with `link: true`; the views reload when it is back.
const rpc = {
  ws: null, next: 1, pending: new Map(), streams: new Map(), up: false, wait: 500, listeners: [], downListeners: [],
  connect() {
    const ws = new WebSocket(`${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/ws`);
    this.ws = ws;
    ws.onopen = async () => {
      this.wait = 500;
      try {
        await this.call('hello', { protocol: 1, signin: false });
      } catch (e) { /* an older or newer prism still answers the rest */ }
      this.up = true;
      setLink(null);
      for (const f of this.listeners) f();
    };
    ws.onmessage = (ev) => {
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
      if (msg.error) p.reject(Object.assign(new Error(msg.error.message), { type: msg.error.data && msg.error.data.type }));
      else p.resolve(msg.result);
    };
    ws.onclose = () => {
      const was = this.ws === ws;
      if (!was) return;
      this.up = false;
      this.ws = null;
      for (const [, p] of this.pending) p.reject(Object.assign(new Error('link down'), { link: true }));
      this.pending.clear();
      this.streams.clear();
      setLink('Reconnecting…', 'needsYou');
      for (const f of this.downListeners) f();
      setTimeout(() => this.connect(), this.wait);
      this.wait = Math.min(this.wait * 2, 8000);
    };
  },
  call(method, params, onNote) {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
      return Promise.reject(Object.assign(new Error('link down'), { link: true }));
    }
    const id = this.next++;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      if (onNote) this.streams.set(id, onNote);
      this.ws.send(JSON.stringify({ jsonrpc: '2.0', id, method, params: params || {} }));
    });
  },
  onUp(f) { this.listeners.push(f); },
  onDown(f) { this.downListeners.push(f); },
};
function setLink(text, st) {
  const el = $('#link');
  el.textContent = text || '';
  if (text) el.dataset.status = st || 'waiting'; else delete el.dataset.status;
}

// ------------------------------------------------------------------ app state and shell
const TABS = [
  ['home', 'Home'], ['chat', 'Chat'], ['runs', 'Runs'], ['settings', 'Settings'], ['plan', 'Plan'],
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
function show(tab) {
  app.tab = tab;
  save();
  for (const el of document.querySelectorAll('[data-tab]')) {
    if (el.dataset.tab === tab) el.setAttribute('aria-current', 'page'); else el.removeAttribute('aria-current');
  }
  for (const s of document.querySelectorAll('#main > section')) s.hidden = s.dataset.view !== tab;
  if (tab === 'home') renderHome();
  if (tab === 'chat') openChat();
  if (tab === 'runs') openRuns();
  if (tab === 'settings') openSettings();
}
function setProject(path) {
  app.project = path;
  save();
  $('#project').value = path;
}

// ------------------------------------------------------------------ home (dashboard)
const STATE = {
  needs_you: { word: 'Needs you', icon: 'person', status: 'needsYou', rank: 0 },
  failed: { word: 'Failed', icon: 'error', status: 'error', rank: 1 },
  running: { word: 'Running', icon: 'running', status: 'running', rank: 2 },
  idle: { word: 'Idle', icon: 'idle', status: 'waiting', rank: 3 },
  unknown: { word: 'Unknown', icon: 'info', status: 'waiting', rank: 4 },
  missing: { word: 'Folder not found', icon: 'warning', status: 'waiting', rank: 5 },
};
const REASON = {
  sign_in: ['Signed out', 'lock'], connection_lost: ['Connection lost', 'link'], choose: ['Run stopped', 'person'],
};
const FILTERS = [
  ['all', 'All'], ['needs_you', 'Needs you'], ['failed', 'Failed'], ['running', 'Running'], ['idle', 'Idle'], ['missing', 'Not found'],
];

async function loadProjects() {
  try {
    const r = await (await fetch('/api/projects', { cache: 'no-store' })).json();
    app.projects = r.projects || [];
    app.window = r.context_window || app.window;
  } catch (e) {
    return;
  }
  const pick = $('#project');
  const keep = app.project;
  pick.replaceChildren(h('option', { value: '' }, 'All projects'),
    ...app.projects.map((p) => h('option', { value: p.path }, p.name)));
  if (keep && !app.projects.some((p) => p.path === keep)) {
    pick.append(h('option', { value: keep }, projectName(keep)));
  }
  pick.value = keep;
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
  if (app.tab === 'home') renderHome();
}

function activity(s) {
  if (s.state === 'needs_you' && s.needs_you_reason === 'sign_in') return 'Claude needs you to sign in';
  if (s.detail && ['unknown', 'needs_you', 'running'].includes(s.state)) return s.detail.replace(/`/g, '');
  if (s.state === 'running') return 'Claude is working';
  if (s.state === 'idle') return 'Nothing running';
  return '';
}

function when(s) {
  if (s.last_activity) return ago(Date.parse(s.last_activity));
  return s.last_opened > 0 ? `opened ${ago(s.last_opened * 1000)}` : 'not opened yet';
}

function card(s) {
  const st = STATE[s.state] || STATE.unknown;
  const reason = s.state === 'needs_you' && REASON[s.needs_you_reason];
  const word = s.state === 'unknown' && (s.detail || '').includes('not set up') ? 'Not set up' : st.word;
  const text = activity(s);
  return h('button', {
    class: 'ui-card app-card', type: 'button', 'data-status': st.status, 'data-state': s.state,
    'aria-label': `Open project ${s.name}, ${word}${text ? ', ' + text : ''}`,
    onclick: () => { setProject(s.path); show('chat'); },
  },
  h('div', { class: 'app-card-top' },
    h('span', { class: 'app-card-name' }, s.name),
    reason ? h('span', { class: 'app-badge' }, icon(reason[1]), reason[0]) : null),
  h('div', { class: 'app-where' }, 'On this computer'),
  h('div', { class: 'app-state' }, icon(st.icon), word),
  text ? h('div', { class: 'app-activity' }, text) : null,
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
  const chips = FILTERS.filter(([f]) => f !== 'missing' || count(f) > 0 || app.filter === f).map(([f, label]) =>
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
      h('p', {}, 'Projects in this folder that are set up for Prism show here.'));
  } else if (!shown.length) body = h('p', { class: 'app-empty' }, 'No projects match. Change the search or the filter.');
  else body = h('div', { class: 'app-cards' }, shown.map(card));
  const focused = document.activeElement && document.activeElement.classList.contains('app-search');
  const pos = focused ? document.activeElement.selectionStart : null;
  view.replaceChildren(h('div', { class: 'app-tools' }, all.length > 1 ? search : null, h('div', { class: 'app-chips', role: 'group', 'aria-label': 'Filter' }, chips)), body);
  if (focused) { const s = $('.app-search'); s.focus(); s.setSelectionRange(pos, pos); }
}

// ------------------------------------------------------------------ chat
// The chat of the chosen project: its running session (attached from the start, so the whole
// conversation shows), or a new one started with the first message.
const chat = {
  path: null, id: null, seq: 0, busy: false, cost: 0, tokens: null, status: null,
  outbox: [], own: new Set(), attached: false, starting: false, ended: false, gen: 0,
  tools: new Map(), partial: null, el: null,
};

function chatView() {
  const view = $('#view-chat');
  if (view.dataset.built === chat.path) return;
  view.dataset.built = chat.path || '';
  if (!chat.path) {
    view.replaceChildren(h('div', { class: 'ui-state' }, h('div', { class: 'ui-state-icon' }, icon('chat')),
      h('h3', {}, 'Choose a project'),
      h('p', {}, 'Pick a project on Home, then talk to Claude about it here.'),
      h('button', { class: 'ui-btn ui-btn-primary', type: 'button', onclick: () => show('home') }, 'Go to Home')));
    return;
  }
  const box = h('textarea', {
    class: 'ui-textarea', id: 'message', rows: '1', 'aria-label': 'Message', placeholder: 'Ask Claude',
    enterkeyhint: 'send',
    onkeydown: (e) => {
      if (e.isComposing) return;
      if (e.key === 'Enter' && !e.shiftKey && !e.ctrlKey && !e.altKey) { e.preventDefault(); submit(); }
      if (e.key === 'j' && e.ctrlKey) { e.preventDefault(); box.setRangeText('\n', box.selectionStart, box.selectionEnd, 'end'); grow(); }
    },
    oninput: () => grow(),
  });
  function grow() { box.style.height = 'auto'; box.style.height = Math.min(box.scrollHeight + 2, window.innerHeight * 0.4) + 'px'; }
  view.replaceChildren(
    h('div', { class: 'app-chathead', id: 'chat-status' }),
    h('div', { class: 'app-transcript', id: 'transcript', role: 'log', 'aria-live': 'polite', 'aria-label': 'Conversation' }),
    h('form', { class: 'app-composer', onsubmit: (e) => { e.preventDefault(); submit(); } },
      box,
      h('button', { class: 'ui-btn ui-btn-danger', type: 'button', id: 'stop', hidden: true, onclick: askStop }, icon('stop'), 'Stop'),
      h('button', { class: 'ui-btn ui-btn-primary', type: 'submit', id: 'send', 'aria-label': 'Send (Enter)' }, icon('send'), h('span', { class: 'lbl' }, 'Send'))),
    h('div', { class: 'app-hint' }, 'Enter sends. Shift+Enter or Ctrl+J adds a line.'));
  chat.el = $('#transcript');
  hello();
  status();
}

function hello() {
  if (chat.el && !chat.el.children.length) {
    chat.el.append(h('div', { class: 'app-hello' }, h('strong', {}, `Ask Claude about ${projectName(chat.path)}`), 'Type below and press Enter.'));
  }
}
function add(el) {
  const t = chat.el;
  if (!t) return el;
  const hi = $('.app-hello', t);
  if (hi) hi.remove();
  const stick = t.scrollHeight - t.scrollTop - t.clientHeight < 80;
  if (chat.partial && chat.partial.isConnected && el !== chat.partial) t.insertBefore(el, chat.partial); else t.append(el);
  if (stick) t.scrollTop = t.scrollHeight;
  return el;
}
function note(text, error, details) {
  add(h('div', { class: 'app-note' + (error ? ' error' : ''), role: error ? 'alert' : null }, text,
    details ? h('details', {}, h('summary', {}, 'Details'), h('pre', {}, details)) : null));
}
function status() {
  const el = $('#chat-status');
  if (!el) return;
  const pct = chat.tokens !== null ? Math.min(100, Math.round(chat.tokens * 100 / app.window)) : null;
  let word; let st;
  if (!rpc.up) { word = 'Reconnecting'; st = 'needsYou'; }
  else if (chat.starting) { word = 'Starting'; st = 'running'; }
  else if (chat.status === 'compacting') { word = 'Shortening the conversation'; st = 'running'; }
  else if (chat.busy) { word = 'Working'; st = 'running'; }
  else if (chat.id) { word = 'Ready'; st = 'waiting'; }
  else { word = 'Not started'; st = 'waiting'; }
  el.replaceChildren(...[
    h('span', { class: 'ui-status', 'data-status': st }, st === 'running' ? h('span', { class: 'ui-spinner', 'aria-hidden': 'true' }) : null, word),
    h('span', { class: 'grow' }),
    pct !== null ? h('span', { class: 'ui-num' }, `Context ${pct}%`) : null,
    h('span', { class: 'ui-num' }, `${usd(chat.cost)} this session`)].filter(Boolean));
  const stop = $('#stop');
  if (stop) stop.hidden = !chat.busy;
}

function resetChat(path) {
  // Leave the old session's stream (the session itself keeps running).
  if (chat.id && chat.attached) rpc.call('session.detach', { id: chat.id }).catch(() => {});
  chat.gen++;
  Object.assign(chat, {
    path, id: null, seq: 0, busy: false, cost: 0, tokens: null, status: null, attached: false,
    starting: false, ended: false, tools: new Map(), partial: null, own: new Set(), outbox: [],
  });
  $('#view-chat').dataset.built = '-';
}

async function openChat() {
  if (chat.path !== (app.project || null)) resetChat(app.project || null);
  chatView();
  if (chat.path && rpc.up) await join();
  const box = $('#message');
  if (box && matchMedia('(pointer: fine)').matches) box.focus();
}

// Find the running session (when none is known) and attach from the last event seen.
async function join() {
  if (!chat.path || chat.attached || !rpc.up) return;
  const gen = chat.gen;
  if (!chat.id) {
    let rows;
    try { rows = (await rpc.call('sessions', { path: chat.path })).sessions || []; } catch (e) { return failed(e); }
    if (gen !== chat.gen) return;
    const live = rows.find((r) => !r.stale && r.status !== 'stopped' && r.status !== 'error');
    if (!live) { status(); return flush(); }
    chat.id = live.id;
  }
  attach(gen);
  flush();
}

function attach(gen) {
  chat.attached = true;
  const id = chat.id;
  rpc.call('session.attach', { path: chat.path, id, from_seq: chat.seq }, (method, p) => {
    if (gen !== chat.gen || method !== 'session.event' || p.id !== id) return;
    if (p.seq <= chat.seq) return;
    chat.seq = p.seq;
    onEvent(p.event);
  }).then((r) => {
    if (gen !== chat.gen) return;
    chat.attached = false;
    if (r && r.end === 'stopped') {
      chat.id = null; chat.seq = 0; chat.busy = false;
      note('This session has ended. Send a message to start a new one.');
      status();
    }
  }, (e) => {
    if (gen !== chat.gen) return;
    chat.attached = false;
    if (!e.link) { chat.id = null; chat.seq = 0; failed(e); }
  });
  status();
}

function failed(e) {
  if (e.link) return;
  const words = {
    claude_missing: 'Claude is not installed on the computer that runs Prism.',
    not_signed_in: 'Claude is not signed in on the computer that runs Prism. Sign in there, then try again.',
    not_initialised: 'This folder is not set up for Prism yet.',
    bad_path: 'This project folder was not found.',
  };
  note(words[e.type] || 'That did not work. Try again.', true, words[e.type] ? null : e.message);
  status();
}

function submit() {
  const box = $('#message');
  const text = box.value.trim();
  if (!text || !chat.path) return;
  box.value = '';
  box.style.height = 'auto';
  const cid = newCid();
  chat.own.add(cid);
  const queued = chat.busy ? h('span', { class: 'app-queued' }, 'Queued – read at the next step') : null;
  add(h('div', { class: 'app-msg user', 'data-cid': cid }, text, queued));
  chat.outbox.push({ cid, text });
  flush();
}

// Send what is waiting, in order; a dropped connection keeps it for the reconnect. The holder
// ignores a `cid` it already has, so a resend never doubles a message.
async function flush() {
  if (chat.flushing || !chat.outbox.length || !rpc.up || !chat.path) return;
  chat.flushing = true;
  const gen = chat.gen;
  try {
    while (chat.outbox.length && gen === chat.gen) {
      if (!chat.id) {
        chat.starting = true; status();
        try {
          const r = await rpc.call('session.start', { path: chat.path, routed: true });
          if (gen !== chat.gen) return;
          chat.id = r.id; chat.seq = 0;
        } finally { chat.starting = false; }
        attach(gen);
      }
      const m = chat.outbox[0];
      try {
        await rpc.call('session.send', { path: chat.path, id: chat.id, text: m.text, cid: m.cid });
        chat.outbox.shift();
        if (!chat.busy) { chat.busy = true; status(); }
      } catch (e) {
        if (e.type === 'session_ended' || e.type === 'not_found') { chat.id = null; continue; }
        throw e;
      }
    }
  } catch (e) {
    if (!e.link) {
      chat.outbox = [];
      failed(e);
    }
  } finally {
    chat.flushing = false;
    status();
  }
}

function askStop() {
  const d = $('#confirm-stop');
  d.showModal();
}
async function stopNow() {
  $('#confirm-stop').close();
  if (!chat.id) return;
  try {
    await rpc.call('session.control', { path: chat.path, id: chat.id, cmd: 'interrupt' });
    note('Stopped. You can send a new message.');
  } catch (e) { failed(e); }
}

function toolSummary(name, input) {
  const v = input && typeof input === 'object' ? input : {};
  const pick = (keys) => { for (const k of keys) if (typeof v[k] === 'string') return v[k]; return null; };
  let s;
  if (name === 'Bash') s = pick(['command']);
  else if (name === 'Grep' || name === 'Glob') s = pick(['pattern']);
  else s = pick(['file_path', 'path', 'command', 'pattern', 'url']);
  if (s === null) s = typeof input === 'string' ? input : JSON.stringify(input || {});
  s = s.replace(/\s+/g, ' ');
  return s.length > 120 ? s.slice(0, 119) + '…' : s;
}

function finishTools() {
  for (const [, t] of chat.tools) if (!t.done) setTool(t, false, '');
}
function setTool(t, isError, preview) {
  t.done = true;
  t.el.dataset.status = isError ? 'error' : 'ok';
  const i = $('.app-icon-wrap', t.el.firstChild);
  i.replaceWith(icon(isError ? 'error' : 'ok'));
  if (preview) t.el.append(h('pre', {}, preview));
}

function onEvent(e) {
  switch (e.type) {
    case 'user': {
      const mine = e.cid && chat.own.has(e.cid);
      if (!mine) add(h('div', { class: 'app-msg user' }, e.text));
      chat.busy = true;
      break;
    }
    case 'routed':
      break;
    case 'text_delta':
      if (!chat.partial || !chat.partial.isConnected) chat.partial = add(h('div', { class: 'app-msg assistant partial' }));
      chat.partial.textContent += e.text;
      break;
    case 'text':
      if (chat.partial) { chat.partial.remove(); chat.partial = null; }
      add(h('div', { class: 'app-msg assistant' }, e.text));
      break;
    case 'tool_use': {
      const el = h('details', { class: 'app-tool', 'data-status': 'running' },
        h('summary', {}, icon('running'), h('span', { class: 'name' }, e.name), h('span', { class: 'what' }, toolSummary(e.name, e.input))));
      chat.tools.set(e.id, { el, done: false });
      add(el);
      break;
    }
    case 'tool_result': {
      const t = chat.tools.get(e.id);
      if (t) setTool(t, e.is_error, e.preview);
      break;
    }
    case 'usage':
      chat.tokens = (e.input_tokens || 0) + (e.cache_read_tokens || 0) + (e.cache_creation_tokens || 0);
      break;
    case 'status':
      chat.status = e.status || null;
      break;
    case 'done':
      chat.busy = false;
      chat.status = null;
      if (chat.partial) { chat.partial.remove(); chat.partial = null; }
      finishTools();
      chat.cost += e.cost_usd || 0;
      if (e.cost_usd) add(h('div', { class: 'app-cost ui-num' }, usd(e.cost_usd)));
      for (const q of document.querySelectorAll('.app-queued')) q.remove();
      if (e.model_rejected) note("Your account can't use this model. Pick another one in Settings.", true);
      else if (e.is_error) note("That didn't work. Try sending it again.", true, e.result || null);
      break;
    case 'rate_limit':
      if (e.status !== 'allowed' && e.status !== 'allowed_warning') note("You've reached a usage limit for now. Try again a little later.", true);
      break;
    case 'compacted':
      note('The conversation was shortened to keep going.');
      break;
    case 'guard_tripped':
      chat.busy = false;
      note(`Stopped to be safe: ${e.message}`, true);
      break;
    case 'sandbox_unavailable':
      chat.busy = false;
      note('The sandbox could not start, so the message was not run.', true, e.why);
      break;
    case 'error':
      chat.busy = false;
      if (chat.partial) { chat.partial.remove(); chat.partial = null; }
      note('Something went wrong while talking to Claude. It may help to try again.', true, e.message);
      break;
    default:
      break;
  }
  status();
}

// ------------------------------------------------------------------ shared pieces of Runs and Settings
function soon(id, title) {
  $(`#view-${id}`).replaceChildren(h('div', { class: 'ui-state' }, h('div', { class: 'ui-state-icon' }, icon(id)),
    h('h3', {}, title), h('p', {}, 'Coming soon. For now, use the desktop app for this.')));
}
function noProject(id, what) {
  $(`#view-${id}`).replaceChildren(h('div', { class: 'ui-state' }, h('div', { class: 'ui-state-icon' }, icon(id)),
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
  WebSearch: 'Looked something up', WebFetch: 'Looked something up', Task: 'Asked a helper', Agent: 'Asked a helper',
};
const runs = {
  path: null, records: [], state: null, shown: 25, loaded: false, busy: false, logId: null, logText: '', progress: '',
  result: null, spentBefore: 0, request: '', check: '', picked: null, text: '', error: null, timer: null, reload: null,
};
const watched = new Set();

function runsKind(r) { return r.is_error || r.guard_tripped ? 'failed' : 'done'; }
function spentSoFar() { return runs.records.reduce((a, r) => a + (r.cost_usd || 0), 0); }
function resetRuns(path) {
  clearTimeout(runs.timer); clearTimeout(runs.reload);
  Object.assign(runs, {
    path, records: [], state: null, shown: 25, loaded: false, busy: false, logId: null, logText: '', progress: '',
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
    const [r, st] = await Promise.all([rpc.call('runs', { path }), rpc.call('run.state', { path })]);
    if (path !== runs.path) return;
    runs.records = r.records || [];
    runs.state = st;
    runs.loaded = true;
    runs.error = null;
  } catch (e) {
    if (e.link || path !== runs.path) return;
    runs.error = e.type === 'not_initialised' ? 'This folder is not set up for Prism yet.' : "The list of runs couldn't be read.";
    runs.loaded = true;
  }
  watchRuns(path);
  // A run started somewhere else has no log to follow: look again until it is over.
  clearTimeout(runs.timer);
  if (runs.state && runs.state.running && !runs.busy) runs.timer = setTimeout(loadRuns, 3000);
  if (app.tab === 'runs') renderRuns();
}
// A live stream of what the project records; each new call refreshes the list.
function watchRuns(path) {
  if (watched.has(path)) return;
  watched.add(path);
  rpc.call('ws.watch', { path }, (method, p) => {
    if (method !== 'ws.event' || !p.event || p.event.type !== 'dispatch_recorded' || path !== runs.path) return;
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
  if (code === 0) runs.result = { ok: true, text: (last === 'done' || !last ? 'Done: the check passed.' : last) + cost };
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
  runs.request = '';
  beginRun(args);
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
  if (!going) { box.replaceChildren(); box.hidden = true; return; }
  box.hidden = false;
  box.replaceChildren(h('span', { class: 'ui-status', 'data-status': 'running' }, h('span', { class: 'ui-spinner', 'aria-hidden': 'true' }), 'Running'),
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
    'aria-label': 'What the run should do', enterkeyhint: 'go', disabled: going,
    oninput: (e) => {
      runs.request = e.target.value; start.disabled = !runs.request.trim();
      e.target.style.height = 'auto'; e.target.style.height = Math.min(e.target.scrollHeight + 2, 160) + 'px';
    },
    onkeydown: (e) => {
      if (e.isComposing) return;
      if (e.key === 'Enter' && !e.shiftKey && !e.ctrlKey && !e.altKey) { e.preventDefault(); startNow(); }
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
      h('span', { class: 'ui-status' }, icon(runs.result.ok ? 'ok' : 'person'), runs.result.ok ? 'Done' : 'Needs you'),
      h('span', {}, runs.result.text),
      runs.result.details ? h('details', { class: 'app-raw' }, h('summary', {}, 'Details'), h('pre', {}, runs.result.details)) : null)
    : null;
  return h('div', { class: 'ui-card app-runbox' },
    h('label', { class: 'ui-label', for: 'run-request' }, 'Start a run'),
    h('div', { class: 'app-runrow' }, input, start),
    h('details', { class: 'app-more' }, h('summary', {}, 'Choose the check'), checkIn),
    h('div', { id: 'run-live', class: 'app-live', hidden: true }),
    result);
}

function callRow(r) {
  const kind = runsKind(r);
  const st = RUN_STATE[kind];
  const task = r.label || (r.agent === 'run' ? 'Run' : r.agent ? r.agent : 'Chat answer');
  const did = Object.entries(r.tool_counts || {}).map(([n, c]) => `${DID[n] || n} (${c})`);
  const denied = (r.permission_denials || []).length;
  const lines = [
    r.label ? h('p', {}, `Task: ${r.label}`) : null,
    r.guard_tripped ? h('p', {}, `A guard stopped it: ${r.guard_tripped}`) : r.is_error ? h('p', {}, 'It ended with an error.') : null,
    h('p', {}, did.length ? `What it did: ${did.join(', ')}` : 'It answered without using a tool.'),
    r.num_turns > 1 ? h('p', {}, `${r.num_turns} steps`) : null,
    denied ? h('p', {}, denied === 1 ? '1 thing it was not allowed to do' : `${denied} things it was not allowed to do`) : null,
    h('p', { class: 'ui-secondary' }, `${r.model} · ${r.input_tokens} in, ${r.output_tokens} out, ${r.cache_read_tokens} read from cache`),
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
  const d = h('details', { class: 'app-run', 'data-status': st.status },
    h('summary', {},
      h('span', { class: 'ui-status' }, icon(st.icon), st.word),
      h('span', { class: 'app-run-main' }, h('span', { class: 'app-run-task' }, task),
        h('span', { class: 'app-run-when ui-num' }, `${whenText(r.ts)} · ${took(r.duration_ms)}`)),
      h('span', { class: 'app-run-cost ui-num' }, usd(r.cost_usd))),
    h('div', { class: 'app-run-body' }, lines, r.transcript ? raw : null));
  d.open = kind === 'failed';
  return d;
}

function renderRuns() {
  const view = $('#view-runs');
  if (!app.project) return noProject('runs', 'its runs');
  const hadFocus = $('#run-request') === document.activeElement;
  const rows = runs.records.slice().sort((a, b) => (runsKind(a) === 'failed' ? 0 : 1) - (runsKind(b) === 'failed' ? 0 : 1) || b.ts.localeCompare(a.ts));
  const failed = rows.filter((r) => runsKind(r) === 'failed').length;
  let list;
  if (!runs.loaded) list = h('div', {}, h('div', { class: 'ui-skeleton' }), h('div', { class: 'ui-skeleton' }));
  else if (runs.error) list = errorBox(runs.error);
  else if (!rows.length) {
    list = (runs.state && runs.state.needs_you) ? null : h('div', { class: 'ui-state' }, h('div', { class: 'ui-state-icon' }, icon('runs')),
      h('h3', {}, 'Nothing has run yet'), h('p', {}, 'Every call to the assistant shows up here with what it cost.'));
  } else {
    const more = rows.length - runs.shown;
    list = h('div', { class: 'app-runs' },
      h('div', { class: 'app-total ui-num' }, `Total ${usd(spentSoFar())} · ${rows.length} call${rows.length === 1 ? '' : 's'}${failed ? ` · ${failed} failed` : ''}`),
      rows.slice(0, runs.shown).map(callRow),
      more > 0 ? h('button', { class: 'ui-btn', type: 'button', onclick: () => { runs.shown += 25; renderRuns(); } }, `Show older (${more} more)`) : null);
  }
  view.replaceChildren(h('div', { class: 'app-page' }, needsYouCard(), runBox(), list));
  renderRunning();
  const ta = $('#run-request');
  if (ta && ta.value) { ta.style.height = 'auto'; ta.style.height = Math.min(ta.scrollHeight + 2, 160) + 'px'; }
  if (hadFocus && ta) { ta.focus(); ta.setSelectionRange(ta.value.length, ta.value.length); }
}

// ------------------------------------------------------------------ settings
const settings = { path: null, data: null, checkup: null, selftest: null, open: {}, draft: {}, errors: {}, failed: false };
const LISTS = {
  memory: { title: 'What Claude remembers', short: 'Memory', none: 'Nothing is remembered yet.', add: 'Add a memory' },
  mcp: { title: 'Connected tools', short: 'Extra tools', none: 'No extra tools yet.', add: 'Add a tool' },
  agents: { title: 'Your helpers', short: 'Helpers', none: 'No helpers yet.', add: 'Add a helper' },
  skills: { title: 'Your skills', short: 'Skills', none: 'No skills yet.', add: 'Add a skill' },
  extensions: { title: 'Your add-ons', short: 'Add-ons', none: 'No add-ons yet.', add: 'Add an add-on' },
};
const SETTING_HELP = {
  memory: 'Facts Claude should always know about this project. Nothing is remembered unless you add it here.',
  mcp: 'Extra tools Claude can use, such as files or databases. Each one is a program or a web address.',
  agents: 'Helpers with their own instructions, for jobs like reviewing or exploring.',
  skills: 'Written know-how Claude loads only when a task needs it.',
  extensions: 'Small programs that add commands to Prism.',
};
const CHECK_LEVEL = {
  problem: { word: 'Needs you', icon: 'error', status: 'error' },
  warn: { word: 'Note', icon: 'info', status: 'waiting' },
  ok: { word: 'OK', icon: 'ok', status: 'ok' },
};

async function openSettings() {
  renderSettings();
  if (rpc.up) await loadSettings();
}
async function loadSettings() {
  if (!app.project) return;
  const path = app.project;
  if (settings.path !== path) Object.assign(settings, { path, data: null, checkup: null, selftest: null, draft: {}, errors: {}, failed: false });
  try {
    const [d, c] = await Promise.all([rpc.call('settings.get', { path }), rpc.call('checkup', { path })]);
    if (path !== app.project) return;
    settings.data = d; settings.checkup = c.lines; settings.failed = false;
    } catch (e) {
    if (e.link) return;
    settings.failed = e.type === 'not_initialised' ? 'This folder is not set up for Prism yet.' : "The settings couldn't be read.";
  }
  if (app.tab === 'settings') renderSettings();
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

function themeSetting() {
  const cur = localStorage.getItem('prism.theme') || 'system';
  const pick = (t) => {
    if (t === 'system') { localStorage.removeItem('prism.theme'); delete document.documentElement.dataset.theme; }
    else { localStorage.setItem('prism.theme', t); document.documentElement.dataset.theme = t; }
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
      case 'install_claude':
        return h('span', { class: 'ui-secondary' }, 'Install it on the computer that runs Prism, then check again.');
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
      ...lines.map(row)]);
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
    items = d.memory.map((line, i) => row(line.replace(/^- /, ''), '', rm(`memory ${i + 1}`, String(i + 1), 'Forgotten', "That memory couldn't be removed.", 'Forget')));
    form = [field('text', 'New memory', 'For example: we use tabs, not spaces'),
      add('Remember this', () => dv('text'), 'Remembered', "That couldn't be saved as a memory. A memory is one line of text.", ['text'])];
  } else if (key === 'mcp') {
    items = d.mcp.map((m) => row(m.name, m.detail, rm(`tool ${m.name}`, m.name, `Tool ${m.name} removed`, "That tool couldn't be removed.")));
    form = [field('name', 'Name', 'files'), field('cmd', 'Command or web address', 'npx my-server, or https://example.com/mcp'),
      add('Add tool', () => `${dv('name')} ${dv('cmd')}`, 'Tool added', "That tool couldn't be added. Give a name, then a command or a web address.", ['name', 'cmd'])];
  } else if (key === 'agents') {
    items = d.agents.map((a) => row(a.name, (a.builtin ? 'Built in · ' : '') + a.description + (a.model ? ` · ${a.model}` : ''),
      a.builtin ? null : rm(`helper ${a.name}`, a.name, `Helper ${a.name} removed`, "That helper couldn't be removed.")));
    form = [field('name', 'Name', 'reviewer'), field('desc', 'What it is for', 'Reviews changes for mistakes'),
      add('Add helper', () => `${dv('name')} | ${dv('desc')}`, 'Helper added',
        `That helper ${nameFail}`, ['name', 'desc'])];
  } else if (key === 'skills') {
    items = d.skills.map((s) => row(s.name, s.detail, rm(`skill ${s.name}`, s.name, `Skill ${s.name} removed`, "That skill couldn't be removed.")));
    form = [field('name', 'Name', 'release-checklist'), field('desc', 'When to use it', 'Use when preparing a release'),
      add('Add skill', () => `${dv('name')} | ${dv('desc')}`, 'Skill added', `That skill ${nameFail}`, ['name', 'desc'])];
  } else {
    const word = { trusted: ['Trusted', 'ok', 'ok'], failed: ['Failed to load', 'error', 'error'], untrusted: ['Not trusted yet', 'lock', 'waiting'] };
    items = d.extensions.map((e) => {
      const w = word[e.state] || word.untrusted;
      const name = e.file.replace(/\.js$/, '');
      const el = row(name, null, rm(`add-on ${name}`, name, `Add-on ${name} removed`, "That add-on couldn't be removed."));
      $('.app-item-main', el).append(h('span', { class: 'ui-status', 'data-status': w[2] }, icon(w[1]), w[0]));
      return el;
    });
    form = [field('name', 'Name', 'my-add-on'),
      add('Add add-on', () => dv('name'), 'Add-on added. It is not trusted yet.', `That add-on ${nameFail}`, ['name'])];
    if (d.extensions.some((e) => e.state !== 'trusted')) {
      form.push(h('p', { class: 'ui-secondary' }, 'Add-ons are code that runs with your rights on the computer that runs Prism. Read and trust them in the desktop app.'));
    }
  }
  const err = settings.errors[key];
  return section(key, L.short, String(items.length), settings.open[key] ?? false,
    [h('p', { class: 'ui-secondary' }, SETTING_HELP[key]),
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
  for (const [table, key] of [['models', 'base_url'], ['models', 'profile'], ['backends', 'command'], ['backends', 'cli']]) {
    for (const [name, entry] of Object.entries(cfg[table] || {})) if (entry && entry[key]) names.push(`${table}.${name}.${key}`);
  }
  return h('div', { class: 'app-setting' },
    h('span', { class: 'ui-secondary' }, 'Where a local model runs and which program runs a backend live in the user settings file on the computer that runs Prism. They can be read there, not changed here.'),
    names.length ? h('details', { class: 'app-raw' }, h('summary', {}, 'Details'), h('pre', {}, names.join('\n'))) : null);
}

function renderSettings() {
  const view = $('#view-settings');
  if (!app.project) {
    view.replaceChildren(h('div', { class: 'app-page' }, themeSetting(),
      h('p', { class: 'ui-secondary' }, 'Pick a project on Home to see its settings.'),
      h('button', { class: 'ui-btn ui-btn-primary', type: 'button', onclick: () => show('home') }, 'Go to Home')));
    return;
  }
  for (const d of document.querySelectorAll('#view-settings details.app-sec')) settings.open[d.dataset.sec] = d.open;
  const kids = [themeSetting()];
  if (settings.failed) kids.push(errorBox(settings.failed));
  else if (!settings.data) kids.push(h('div', { class: 'ui-skeleton' }), h('div', { class: 'ui-skeleton' }));
  else kids.push(checkupSection(), ...Object.keys(LISTS).map(listSection), userLevelNote());
  view.replaceChildren(h('div', { class: 'app-page' }, kids));
}

// ------------------------------------------------------------------ start
buildTabs();
soon('plan', 'Plan it with me');
$('#project').addEventListener('change', (e) => {
  setProject(e.target.value);
  show(e.target.value ? 'chat' : 'home');
});
$('#stop-keep').addEventListener('click', () => $('#confirm-stop').close());
$('#stop-yes').addEventListener('click', stopNow);
rpc.onUp(async () => {
  await loadProjects();
  if (chat.path) { await join(); status(); }
  if (app.tab === 'runs') runsReconnected();
  if (app.tab === 'settings') loadSettings();
});
rpc.onDown(() => { status(); watched.clear(); });
setInterval(() => { if (rpc.up && app.tab === 'home' && !document.hidden) loadProjects(); }, 10000);
show(app.tab);
setLink('Connecting…');
rpc.connect();
