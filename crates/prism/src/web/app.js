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

// ------------------------------------------------------------------ placeholders and settings
function soon(id, title) {
  $(`#view-${id}`).replaceChildren(h('div', { class: 'ui-state' }, h('div', { class: 'ui-state-icon' }, icon(id)),
    h('h3', {}, title), h('p', {}, 'Coming soon. For now, use the desktop app for this.')));
}
function renderSettings() {
  const cur = localStorage.getItem('prism.theme') || 'system';
  const pick = (t) => {
    if (t === 'system') { localStorage.removeItem('prism.theme'); delete document.documentElement.dataset.theme; }
    else { localStorage.setItem('prism.theme', t); document.documentElement.dataset.theme = t; }
    renderSettings();
  };
  $('#view-settings').replaceChildren(
    h('div', { class: 'app-setting' }, h('span', { class: 'ui-label', id: 'theme-label' }, 'Theme'),
      h('div', { class: 'app-segment', role: 'group', 'aria-labelledby': 'theme-label' },
        [['system', 'System'], ['light', 'Light'], ['dark', 'Dark']].map(([t, label]) =>
          h('button', { class: 'ui-btn', type: 'button', 'aria-pressed': String(cur === t), onclick: () => pick(t) }, label)))),
    h('p', { class: 'ui-secondary', style: 'padding-top:12px' }, 'More settings are coming soon.'));
}

// ------------------------------------------------------------------ start
buildTabs();
soon('runs', 'Runs');
soon('plan', 'Plan it with me');
renderSettings();
$('#project').addEventListener('change', (e) => {
  setProject(e.target.value);
  show(e.target.value ? 'chat' : 'home');
});
$('#stop-keep').addEventListener('click', () => $('#confirm-stop').close());
$('#stop-yes').addEventListener('click', stopNow);
rpc.onUp(async () => {
  await loadProjects();
  if (chat.path) { await join(); status(); }
});
rpc.onDown(() => status());
setInterval(() => { if (rpc.up && app.tab === 'home' && !document.hidden) loadProjects(); }, 10000);
show(app.tab);
setLink('Connecting…');
rpc.connect();
