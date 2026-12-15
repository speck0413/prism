'use strict';
// The Board: every card of the project's plans by stage (board.get; prism_core::board). The
// columns are To do, Planned, Building, Checking, Needs you and Done. A phone held upright shows
// one column at a time (swipe, or the column tabs with their counts); a phone on its side shows
// several; a tablet or a computer all six. Cards move while a build runs (the board is read
// again every second and a half then). Tap a card for its details: Build, Move up / down, Edit,
// Open in the plan. Uses app.js's helpers (h, rpc, sheet, menuSheet, toast, show, plan).

const board = { path: null, data: null, error: null, col: 0, group: '', poll: 0, gen: 0, scrolling: 0 };
const BOARD_STATUS = { todo: 'waiting', planned: 'waiting', building: 'running', checking: 'running', needs_you: 'needsYou', done: 'ok' };
const BOARD_ICON = { todo: 'idle', planned: 'list', building: 'running', checking: 'running', needs_you: 'person', done: 'ok' };

function resetBoard(path) {
  clearTimeout(board.poll);
  Object.assign(board, { path, data: null, error: null, col: 0, group: '' });
  board.gen++;
}
async function openBoard() {
  if (!app.project) { resetBoard(null); noProject('board', 'its board'); return; }
  if (board.path !== app.project) resetBoard(app.project);
  renderBoard();
  if (rpc.up) await loadBoard();
}
async function loadBoard() {
  const { path } = board; const gen = board.gen;
  if (!path || !rpc.up) return;
  clearTimeout(board.poll);
  try {
    const d = await rpc.call('board.get', { path });
    if (gen !== board.gen) return;
    board.data = d; board.error = null;
  } catch (e) {
    if (e.link || gen !== board.gen) return;
    board.error = e.type === 'not_initialised' ? 'This folder is not set up for Prism yet.' : "The board couldn't be read.";
  }
  if (app.tab === 'board') {
    renderBoard();
    // Live while a build runs; otherwise a slower look for builds started elsewhere.
    board.poll = setTimeout(loadBoard, board.data && board.data.building ? 1500 : 6000);
  }
}
const portrait = () => matchMedia('(max-width: 599px) and (orientation: portrait)').matches;

function renderBoard() {
  const view = $('#view-board');
  if (!app.project) return noProject('board', 'its board');
  const d = board.data;
  if (board.error) { setKids(view, h('div', { class: 'app-page' }, errorBox(board.error))); return; }
  if (!d) { setKids(view, h('div', { class: 'app-page' }, h('div', { class: 'ui-skeleton' }), h('div', { class: 'ui-skeleton' }))); return; }
  if (!d.groups.length) {
    setKids(view, h('div', { class: 'app-page' }, h('p', { class: 'app-empty' }, 'No plan yet, so the board is empty. Import the project or plan something first.'),
      h('button', { class: 'ui-btn ui-btn-primary', type: 'button', onclick: () => show('plan') }, 'Go to Plan')));
    return;
  }
  const keep = $('#board-cols') ? $('#board-cols').scrollLeft : 0;
  const inGroup = (k) => !board.group || k.plan === board.group;
  const cols = d.columns.map((c) => ({ ...c, cards: c.cards.filter(inGroup) }));
  const all = cols.reduce((n, c) => n + c.cards.length, 0);
  const done = (cols.find((c) => c.key === 'done') || { cards: [] }).cards.length;
  const s = d.summary;
  const head = h('div', { class: 'app-board-head' },
    h('div', { class: 'app-board-title' },
      h('strong', {}, s ? shortText(s.title, 80) : projectName(board.path)),
      h('span', { class: 'ui-secondary ui-num' }, `${all} cards · ${done} done`),
      d.building ? h('span', { class: 'ui-status', 'data-status': 'running' }, h('span', { class: 'ui-spinner', 'aria-hidden': 'true' }), 'Building') : null),
    s && (s.about || s.areas.length) ? h('details', { class: 'app-board-spec' },
      h('summary', {}, h('span', {}, s.about ? shortText(s.about.split('\n')[0], 140) : 'Spec'), h('span', { class: 'app-sec-sum ui-num' }, `${s.lines} spec lines`)),
      h('div', { class: 'app-sec-body' },
        s.about ? h('p', { class: 'ui-secondary' }, s.about) : null,
        h('div', { class: 'app-chips' }, s.areas.map((a) => h('span', { class: 'ui-chip' }, `${a.name} · ${a.lines}`))))) : null,
    d.groups.length > 1 ? h('div', { class: 'app-chips', role: 'group', 'aria-label': 'Card groups' },
      h('button', { class: 'ui-btn app-chip', type: 'button', 'aria-pressed': String(!board.group), onclick: () => { board.group = ''; renderBoard(); } }, 'All'),
      d.groups.map((g) => h('button', { class: 'ui-btn app-chip', type: 'button', 'aria-pressed': String(board.group === g.plan), 'aria-label': `Group ${g.label}`,
        onclick: () => { board.group = g.plan; renderBoard(); } }, `${g.label} ${g.done}/${g.total}`))) : null);
  const tabs = h('div', { class: 'app-board-tabs', role: 'tablist', 'aria-label': 'Columns' }, cols.map((c, i) => h('button', {
    class: 'app-board-tab', type: 'button', role: 'tab', 'aria-selected': String(i === board.col), 'data-status': c.cards.length && c.key === 'needs_you' ? 'needsYou' : null,
    'aria-label': `${c.label}, ${c.cards.length} card${c.cards.length === 1 ? '' : 's'}`, onclick: () => boardGo(i),
  }, h('span', {}, c.label), h('span', { class: 'app-board-count ui-num' }, String(c.cards.length)))));
  const groupOf = (plan) => (d.groups.find((g) => g.plan === plan) || {}).label || '';
  const colEls = cols.map((c) => h('section', { class: 'app-board-col', 'data-col': c.key, 'aria-label': `${c.label}, ${c.cards.length} cards` },
    h('div', { class: 'app-board-colhead', 'data-status': c.cards.length ? BOARD_STATUS[c.key] : null }, h('span', {}, c.label), h('span', { class: 'app-board-count ui-num' }, String(c.cards.length))),
    h('div', { class: 'app-board-list' }, c.cards.length ? c.cards.map((k) => boardCard(k, c, d.groups.length > 1 && !board.group ? groupOf(k.plan) : '')) : h('p', { class: 'app-board-empty' }, 'Nothing here.'))));
  const strip = h('div', { class: 'app-board-cols', id: 'board-cols', onscroll: boardScrolled }, colEls);
  setKids(view, h('div', { class: 'app-board' }, head, tabs, strip));
  strip.scrollLeft = keep;
}
function boardCard(k, c, group) {
  const st = BOARD_STATUS[c.key];
  const cap = [k.area, group, k.held ? 'On hold' : '', k.next ? 'Next' : ''].filter(Boolean).join(' · ');
  return h('button', { class: 'app-bcard', type: 'button', 'data-status': st, 'data-card': k.id, 'aria-label': `Card ${k.id} ${k.title}, ${c.label}`, onclick: () => boardCardSheet(k, c) },
    h('span', { class: 'app-bcard-top' }, h('span', { class: 'app-cardicon' }, icon(BOARD_ICON[c.key])), h('span', { class: 'app-cardid ui-num' }, k.id), h('span', { class: 'app-bcard-title' }, k.title)),
    cap ? h('span', { class: 'app-bcard-cap' }, cap) : null,
    c.key === 'needs_you' && k.reason ? h('span', { class: 'app-bcard-why' }, shortText(k.reason, 120)) : null);
}
// The phone's column tabs follow the swipe; a tab scrolls to its column.
function boardScrolled(e) {
  const el = e.target;
  if (!portrait()) return;
  const i = Math.round(el.scrollLeft / Math.max(1, el.clientWidth));
  if (i === board.col) return;
  board.col = i;
  for (const [n, t] of [...document.querySelectorAll('.app-board-tab')].entries()) t.setAttribute('aria-selected', String(n === i));
}
function boardGo(i) {
  board.col = i;
  const el = $('#board-cols');
  if (el) el.scrollTo({ left: i * el.clientWidth, behavior: 'smooth' });
  for (const [n, t] of [...document.querySelectorAll('.app-board-tab')].entries()) t.setAttribute('aria-selected', String(n === i));
}
async function boardAct(planId, params, okText) {
  try {
    const r = await rpc.call('cards.act', { path: board.path, plan: planId, ...params });
    toast(r.notice || okText || 'Done');
  } catch (e) {
    toast(e.link ? 'Reconnecting. Try again in a moment.' : e.message || "That couldn't be done.");
    return false;
  }
  await loadBoard();
  return true;
}
// A card's details and what can be done with it.
async function boardCardSheet(k, c) {
  let p;
  try { p = await rpc.call('plan.get', { path: board.path, plan: k.plan }); } catch (e) { toast(e.link ? 'Reconnecting. Try again in a moment.' : "That card couldn't be read."); return; }
  const card = p.cards && p.cards.cards[k.id];
  if (!card) { toast('That card is gone.'); loadBoard(); return; }
  const line = (key, v) => (v && String(v).trim() ? h('p', {}, h('span', { class: 'app-cardkey' }, `${key}: `), v) : null);
  const running = p.build && p.build.running;
  const notStarted = card.status === 'not_started';
  const run = card.status === 'in_progress';
  const btn = (label, enabled, f, primary) => h('button', { class: 'ui-btn' + (primary ? ' ui-btn-primary' : ''), type: 'button', disabled: !enabled, onclick: () => { d.close(); f(); } }, label);
  const body = h('div', { class: 'app-sheet-list app-carddetail' },
    h('p', {}, h('span', { class: 'ui-chip', 'data-status': BOARD_STATUS[c.key] }, c.label), ' ', h('span', { class: 'ui-secondary' }, p.idea ? shortText(p.idea, 60) : '')),
    line('A tester', card.acceptance), line('Builds', card.spec), card.est_lines ? line('Size', `about ${card.est_lines} changed lines`) : null,
    card.status === 'needs_you' ? h('p', { class: 'app-cardneed' }, `Needs you: ${card.reason}`) : null,
    card.status === 'done' ? [line('Evidence', card.evidence), line('Commit', card.commit)] : null,
    run ? h('p', { class: 'ui-secondary app-runwhy' }, 'This card is running. Stop it first to edit or move it.') : null,
    !notStarted ? null : h('p', { class: 'ui-secondary' }, running ? 'A build of this plan is running; this card waits its turn.' : 'Build runs this card next, then the plan\'s other cards.'));
  const foot = h('div', { class: 'app-actions app-board-actions' },
    btn('Build', card.status !== 'done' && !(running && card.status === 'in_progress'), () => boardAct(k.plan, { act: card.status === 'needs_you' ? 'retry' : 'build_card', card: k.id }), true),
    btn('Move up', !run && card.can_up, () => boardAct(k.plan, { act: 'move', card: k.id, step: -1 }, `${k.id} moved up.`)),
    btn('Move down', !run && card.can_down, () => boardAct(k.plan, { act: 'move', card: k.id, step: 1 }, `${k.id} moved down.`)),
    btn('Edit', !run, () => boardEdit(k.plan, card)),
    btn('Open in the plan', true, async () => { show('plan'); await resumePlan(k.plan); }));
  const d = sheet('board-card', `${k.id} ${k.title}`, body, [foot]);
}
function boardEdit(planId, k) {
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
    if (await boardAct(planId, { act: 'edit', card: k.id, title: title.value, acceptance: acc.value, spec: spec.value }, `${k.id} changed.`)) d.close();
  } }, 'Save changes');
  const d = sheet('board-edit', `Edit ${k.id}`, h('div', { class: 'app-sheet-list' }, tl, title, al, acc, sl, spec),
    [h('button', { class: 'ui-btn', type: 'button', onclick: () => d.close() }, 'Cancel'), save]);
}

// app.js showed the saved tab before this file was read.
if (app.tab === 'board') openBoard();
