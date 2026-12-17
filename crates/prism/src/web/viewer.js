// The in-app viewer: a web page or a project's file over the whole window, with the title or
// address, Save (a file), "Open in browser" (a page) and an X at the top right (Escape closes it
// on a computer). A file shows by its type: a page runs in a sandbox, a picture, video or sound
// natively, a PDF with every page (pdf.js, loaded only then), Markdown, text and code, a CSV as a
// table, a Word, Excel or PowerPoint file as its converted text; anything else gets its name,
// size and Save.
// A project's file comes from /api/view (confined to the project) and runs in a sandboxed frame
// with no same-origin rights, so it cannot read this app's cookies or call its API. An outside page
// that refuses to be framed (X-Frame-Options or CSP) is noticed by a load failure or a timeout,
// never by reading the page, and gets a plain message with "Open in browser" instead.
// Loaded after app.js and uses its helpers (h, icon, toast, chat, app).
'use strict';

const VIEW_WAIT_MS = 12000;
const viewer = { el: null, back: null, timer: 0, probe: null };

const isHtmlName = (name) => /\.html?$/i.test(name || '');
const isWebUrl = (s) => /^https?:\/\/\S+$/i.test(s || '');

// The project folder a link or `/open` is read against: this chat's, else the app project's.
const viewProject = () => (typeof chat !== 'undefined' && chat.path) || (typeof app !== 'undefined' && app.project) || '';

// A link's target as a path inside the project, or null: a path with no scheme that stays inside
// (`./` and `%20` undone, a `..` that would leave the project refused), or an absolute path under
// the project folder. `#anchor` links, other schemes and everything else are not files.
function fileLinkTarget(href, project) {
  let t = String(href || '').trim().replace(/^<|>$/g, '');
  if (!t || t.startsWith('#') || t.startsWith('//')) return null;
  if (/^[a-z][a-z0-9+.-]*:/i.test(t) && !/^[a-z]:[\\/]/i.test(t)) return null;
  t = t.replace(/[?#].*$/, '');
  try { t = decodeURIComponent(t); } catch (e) { /* keep it as written */ }
  t = t.replace(/\\/g, '/');
  const root = String(project === undefined ? viewProject() : project).replace(/\\/g, '/').replace(/\/$/, '');
  if (t.startsWith('/') || /^[a-z]:\//i.test(t)) {
    if (!root || !t.toLowerCase().startsWith(root.toLowerCase() + '/')) return null;
    t = t.slice(root.length + 1);
  }
  const out = [];
  for (const seg of t.split('/')) {
    if (!seg || seg === '.') continue;
    if (seg === '..') { if (!out.length) return null; out.pop(); } else out.push(seg);
  }
  return out.length ? out.join('/') : null;
}

// `/open X`, a link, a file: what to show. A project file is a path inside the project.
function viewTarget(text, project) {
  const t = String(text || '').trim().replace(/^<|>$/g, '');
  if (isWebUrl(t)) return { url: t };
  if (/^[a-z][a-z0-9+.-]*:/i.test(t) && !/^[a-z]:[\\/]/i.test(t)) return null;
  if (!t || !project) return null;
  const rel = fileLinkTarget(t, project);
  return rel ? { path: project, file: rel } : null;
}

function viewSrc(t) {
  return t.url ? t.url : `/api/view?path=${encodeURIComponent(t.path)}&file=${encodeURIComponent(t.file)}`;
}
// A project file as bytes (`save`: as a download with its name).
function fileSrc(t, save) {
  return `/api/file?path=${encodeURIComponent(t.path)}&file=${encodeURIComponent(t.file)}${save ? '&download=1' : ''}`;
}

const FILE_KINDS = [
  ['html', /\.html?$/i],
  ['image', /\.(png|jpe?g|gif|webp|avif|svg|bmp)$/i],
  ['video', /\.(mp4|m4v|webm|mov)$/i],
  ['audio', /\.(mp3|m4a|wav|ogg|oga)$/i],
  ['pdf', /\.pdf$/i],
  ['markdown', /\.(md|markdown)$/i],
  ['csv', /\.(csv|tsv)$/i],
  ['office', /\.(docx|xlsx|pptx)$/i],
  ['text', /\.(txt|log|json|jsonl|toml|ya?ml|xml|ini|cfg|conf|env|rs|py|js|mjs|cjs|ts|tsx|jsx|c|h|cc|cpp|hpp|ino|sh|bash|zsh|css|sql|rb|go|java|kt|swift|lua|mk|diff|patch|tex|gitignore|lock|rst)$|(^|\/)(makefile|dockerfile|readme|license)$/i],
];
const fileKind = (name) => (FILE_KINDS.find(([, re]) => re.test(name || '')) || ['other'])[0];
const TEXT_CAP = 512 * 1024;
const CSV_ROWS = 500;

function closeViewer() {
  if (!viewer.el) return;
  clearTimeout(viewer.timer);
  if (viewer.probe) viewer.probe.remove();
  viewer.probe = null;
  if (viewer.pdf) { try { viewer.pdf.destroy(); } catch (e) { /* already gone */ } }
  viewer.pdf = null;
  if (viewer.seen) viewer.seen.disconnect();
  viewer.seen = null;
  viewer.el.remove();
  viewer.el = null;
  document.body.classList.remove('app-viewing');
  if (viewer.back && document.contains(viewer.back)) viewer.back.focus();
  viewer.back = null;
}

function openOutside(src) {
  const w = window.open(src, '_blank', 'noopener,noreferrer');
  if (!w) toast("The browser didn't open it. Allow pop-ups for this page, or copy the address.");
}

// The plain message shown instead of a page that cannot be shown here.
function viewRefused(body, src, why) {
  setKids(body, h('div', { class: 'app-web-refused', role: 'status' },
    h('p', {}, why),
    h('button', { class: 'ui-btn ui-btn-primary', type: 'button', onclick: () => openOutside(src) }, 'Open in browser')));
}

// t: { url } for a web page, { path, file } for a project file; `source` shows a file's text.
function openViewer(t, source) {
  if (!t) return;
  closeViewer();
  const src = viewSrc(t);
  const name = t.url ? '' : t.file.split('/').pop();
  const title = t.url ? (t.title || t.url.replace(/^https?:\/\//i, '').split(/[/?#]/)[0]) : name;
  const sub = t.url || t.file;
  const kind = t.url ? 'web' : fileKind(name);
  viewer.back = document.activeElement;
  const close = h('button', { class: 'ui-btn ui-btn-quiet app-web-x', type: 'button', 'aria-label': 'Close',
    html: '<svg class="app-icon" viewBox="0 0 24 24" aria-hidden="true"><path d="M6 6l12 12M18 6L6 18"/></svg>' });
  close.addEventListener('click', closeViewer);
  const page = kind === 'web' || kind === 'html';
  const frame = page ? h('iframe', { class: 'app-web-frame', title, referrerpolicy: 'no-referrer' }) : null;
  if (frame) frame.setAttribute('sandbox', t.url
    // Someone else's site, in its own origin; it may not move this app's window.
    ? 'allow-scripts allow-same-origin allow-forms allow-popups allow-popups-to-escape-sandbox'
    : 'allow-scripts');
  const body = h('div', { class: 'app-web-body' + (page ? '' : ' app-web-doc') }, frame);
  const save = t.url ? null : h('a', { class: 'ui-btn ui-btn-quiet app-web-save', href: fileSrc(t, true), download: name, 'aria-label': `Save ${name}` }, 'Save');
  const bar = h('div', { class: 'app-web-bar' },
    h('div', { class: 'app-web-title' }, h('strong', {}, title), h('span', { class: 'app-web-sub', title: sub }, sub)),
    source && !t.url ? h('button', { class: 'ui-btn ui-btn-quiet', type: 'button', onclick: () => { closeViewer(); source(); } }, 'Source') : null,
    save,
    page ? h('button', { class: 'ui-btn ui-btn-quiet app-web-out', type: 'button', onclick: () => openOutside(src) }, 'Open in browser') : null,
    close);
  const el = h('div', { class: 'app-web', role: 'dialog', 'aria-modal': 'true', 'aria-label': `Viewing ${title}` }, bar, body);
  el.addEventListener('keydown', (e) => { if (e.key === 'Escape') { e.preventDefault(); closeViewer(); } });
  viewer.el = el;
  document.body.append(el);
  document.body.classList.add('app-viewing');
  close.focus();
  if (!t.url) { openFileIn(t, kind, el, body, frame, save, src); return; }
  let loaded = false;
  frame.addEventListener('load', () => { loaded = true; });
  // A site that refuses framing still fires the frame's load (an error page), so a hidden
  // probe that does report the failure is loaded beside it.
  const probe = h('object', { class: 'app-web-probe', type: 'text/html', 'aria-hidden': 'true', tabindex: '-1' });
  probe.addEventListener('error', () => {
    if (viewer.el !== el) return;
    clearTimeout(viewer.timer);
    probe.remove();
    viewRefused(body, src, "This site doesn't let other apps show it. Open it in your browser instead.");
  });
  probe.addEventListener('load', () => probe.remove());
  probe.data = src;
  viewer.probe = probe;
  document.body.append(probe);
  viewer.timer = setTimeout(() => {
    if (viewer.el === el && !loaded) viewRefused(body, src, "This page didn't load here. Open it in your browser instead.");
  }, VIEW_WAIT_MS);
  frame.src = src;
}

// ---- a project's file: found first (a missing one is said plainly), then shown by its type.
const plain = (text) => h('div', { class: 'app-web-refused', role: 'status' }, h('p', {}, text));
const sizeText = (n) => (n < 1024 ? `${n} B` : n < 1048576 ? `${Math.round(n / 1024)} KB` : `${(n / 1048576).toFixed(1)} MB`);

async function openFileIn(t, kind, el, body, frame, save, src) {
  const live = () => viewer.el === el;
  const url = fileSrc(t);
  let size = 0;
  try {
    // One byte asks whether the file is there and how big it is.
    const r = await fetch(url, { headers: { Range: 'bytes=0-0' } });
    if (!live()) return;
    if (r.status === 404) {
      if (save) save.remove();
      setKids(body, plain("That file isn't in the project."));
      return;
    }
    if (!r.ok && r.status !== 416) throw new Error(String(r.status));
    size = Number((r.headers.get('Content-Range') || '').split('/').pop()) || 0;
  } catch (e) {
    if (live()) setKids(body, plain("That file couldn't be opened."));
    return;
  }
  const failed = (text) => { if (live()) setKids(body, plain(text || "That file couldn't be shown here. Save gives you the file.")); };
  try {
    if (kind === 'html') {
      let loaded = false;
      frame.addEventListener('load', () => { loaded = true; });
      viewer.timer = setTimeout(() => { if (live() && !loaded) viewRefused(body, src, "This page didn't load here. Open it in your browser instead."); }, VIEW_WAIT_MS);
      frame.src = src;
    } else if (kind === 'image') {
      const img = h('img', { class: 'app-fv-img', alt: t.file.split('/').pop() });
      img.addEventListener('error', () => failed());
      img.src = url;
      setKids(body, h('div', { class: 'app-fv app-fv-zoom' }, img));
    } else if (kind === 'video' || kind === 'audio') {
      const media = h(kind, { class: 'app-fv-' + kind, controls: true, preload: 'metadata', playsinline: true });
      media.addEventListener('error', () => failed("That file can't be played here. Save gives you the file."));
      media.src = url;
      setKids(body, h('div', { class: 'app-fv app-fv-center' }, media));
    } else if (kind === 'pdf') {
      await showPdf(t, url, body, live, failed);
    } else if (kind === 'office') {
      const r = await fetch(`/api/preview?path=${encodeURIComponent(t.path)}&file=${encodeURIComponent(t.file)}`);
      if (!live()) return;
      if (!r.ok) { failed("This file can't be previewed. Save gives you the real file."); return; }
      const text = (await r.text()).replace(/^<!-- page: \d+ -->\s*$/gm, '');
      setKids(body, h('div', { class: 'app-fv' },
        h('p', { class: 'app-fv-note' }, 'Preview shows the text; Save gives the real file.'),
        h('div', { class: 'md app-fv-md' }, markdown(text))));
    } else if (kind === 'markdown' || kind === 'text' || kind === 'csv') {
      const r = await fetch(url, size > TEXT_CAP ? { headers: { Range: `bytes=0-${TEXT_CAP - 1}` } } : undefined);
      if (!live()) return;
      if (!r.ok) throw new Error(String(r.status));
      const text = await r.text();
      if (!live()) return;
      const cut = size > TEXT_CAP ? h('p', { class: 'app-fv-note' }, `This file is large (${sizeText(size)}), so only the start is shown.`) : null;
      if (kind === 'markdown') setKids(body, h('div', { class: 'app-fv' }, cut, h('div', { class: 'md app-fv-md' }, markdown(text))));
      else if (kind === 'csv') setKids(body, h('div', { class: 'app-fv' }, cut, csvTable(text, /\.tsv$/i.test(t.file) ? '\t' : ',')));
      else setKids(body, h('div', { class: 'app-fv app-fv-code' }, cut, codeView(text, t.file.split('/').pop())));
    } else {
      setKids(body, h('div', { class: 'app-fv app-fv-center' },
        h('div', { class: 'app-fv-other' },
          h('span', { class: 'app-fv-icon', 'aria-hidden': 'true' }, icon(fileIcon(t.file))),
          h('strong', {}, t.file.split('/').pop()),
          h('span', { class: 'ui-secondary' }, sizeText(size)),
          h('span', { class: 'ui-secondary' }, "This kind of file can't be shown here."),
          h('a', { class: 'ui-btn ui-btn-primary', href: fileSrc(t, true), download: t.file.split('/').pop() }, 'Save'))));
    }
  } catch (e) {
    failed();
  }
}

// A CSV or TSV as a table: the first row is the header; the first CSV_ROWS rows are shown.
function parseCsv(text, sep) {
  const rows = [];
  let row = []; let cell = ''; let quoted = false;
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (quoted) {
      if (c === '"') { if (text[i + 1] === '"') { cell += '"'; i++; } else quoted = false; } else cell += c;
    } else if (c === '"' && !cell) quoted = true;
    else if (c === sep) { row.push(cell); cell = ''; }
    else if (c === '\n' || c === '\r') {
      if (c === '\r' && text[i + 1] === '\n') i++;
      row.push(cell); cell = '';
      rows.push(row); row = [];
    } else cell += c;
  }
  if (cell || row.length) { row.push(cell); rows.push(row); }
  return rows.filter((r) => r.length > 1 || r[0] !== '');
}
function csvTable(text, sep) {
  const rows = parseCsv(text, sep);
  if (!rows.length) return h('p', { class: 'app-fv-note' }, 'This file is empty.');
  const [head, ...rest] = rows;
  const shown = rest.slice(0, CSV_ROWS);
  const cols = Math.max(head.length, ...shown.map((r) => r.length));
  const fill = (r) => Array.from({ length: cols }, (_, i) => r[i] || '');
  return h('div', { class: 'app-fv-tablebox' },
    h('table', { class: 'app-fv-table' },
      h('thead', {}, h('tr', {}, fill(head).map((c) => h('th', { scope: 'col' }, c)))),
      h('tbody', {}, shown.map((r) => h('tr', {}, fill(r).map((c) => h('td', {}, c)))))),
    rest.length > shown.length ? h('p', { class: 'app-fv-note' }, `Showing the first ${CSV_ROWS.toLocaleString()} of ${rest.length.toLocaleString()} rows. Save gives the whole file.`) : null);
}

// A PDF with every page, in one scroll, drawn by pdf.js (an iPhone's own frame shows only page 1).
// The library is fetched only when a PDF is opened. Pages are drawn as they come near the screen.
let pdfjsLib = null;
async function loadPdfjs() {
  if (!pdfjsLib) {
    pdfjsLib = await import('/vendor/pdfjs/pdf.min.mjs');
    pdfjsLib.GlobalWorkerOptions.workerSrc = '/vendor/pdfjs/pdf.worker.min.mjs';
  }
  return pdfjsLib;
}
async function showPdf(t, url, body, live, failed) {
  const wait = h('div', { class: 'app-web-refused', role: 'status' }, h('p', {}, 'Opening the PDF…'));
  setKids(body, wait);
  const [lib, data] = await Promise.all([loadPdfjs(), fetch(url).then((r) => { if (!r.ok) throw new Error(String(r.status)); return r.arrayBuffer(); })]);
  if (!live()) return;
  let doc;
  try {
    doc = await lib.getDocument({ data: new Uint8Array(data) }).promise;
  } catch (e) {
    failed("This PDF couldn't be shown here. Save gives you the file.");
    return;
  }
  if (!live()) { doc.destroy(); return; }
  viewer.pdf = doc;
  const list = h('div', { class: 'app-pdf', 'aria-label': `${doc.numPages} pages` });
  const scroller = h('div', { class: 'app-fv app-fv-zoom app-fv-pdf' }, list);
  setKids(body, scroller);
  const first = await doc.getPage(1);
  const wide = () => Math.max(240, Math.min(scroller.clientWidth - 16, 1100));
  const ratio = (p) => { const v = p.getViewport({ scale: 1 }); return v.height / v.width; };
  const pages = [];
  for (let n = 1; n <= doc.numPages; n++) {
    const box = h('div', { class: 'app-pdf-page', 'data-page': String(n), role: 'img', 'aria-label': `Page ${n} of ${doc.numPages}` });
    box.style.aspectRatio = `1 / ${ratio(first)}`;
    pages.push(box);
  }
  list.append(...pages);
  const draw = async (box) => {
    if (box.dataset.state) return;
    box.dataset.state = 'drawing';
    try {
      const page = await doc.getPage(Number(box.dataset.page));
      if (!live()) return;
      const css = wide();
      const base = page.getViewport({ scale: 1 });
      // The phone's canvas memory is small: at most about 12 million pixels a page.
      let dpr = Math.min(window.devicePixelRatio || 1, 2);
      while (dpr > 1 && css * dpr * css * (base.height / base.width) * dpr > 12e6) dpr -= 0.5;
      const view = page.getViewport({ scale: (css / base.width) * dpr });
      const canvas = h('canvas', { class: 'app-pdf-canvas' });
      canvas.width = Math.floor(view.width);
      canvas.height = Math.floor(view.height);
      canvas.style.width = '100%';
      box.style.aspectRatio = `${base.width} / ${base.height}`;
      await page.render({ canvasContext: canvas.getContext('2d'), viewport: view }).promise;
      if (!live()) return;
      box.replaceChildren(canvas);
      box.dataset.state = 'drawn';
    } catch (e) {
      box.dataset.state = 'failed';
      box.textContent = `Page ${box.dataset.page} couldn't be drawn.`;
    }
  };
  viewer.seen = new IntersectionObserver((entries) => {
    for (const e of entries) if (e.isIntersecting) draw(e.target);
  }, { root: scroller, rootMargin: '1200px 0px' });
  for (const box of pages) viewer.seen.observe(box);
}

// Escape from anywhere on a computer (the frame keeps its own keys while it has focus).
document.addEventListener('keydown', (e) => { if (e.key === 'Escape' && viewer.el) { e.preventDefault(); closeViewer(); } });

// A click on a link in an answer: web pages and the project's HTML files open in the viewer.
// Ctrl/Cmd-click and the middle button keep the browser's own new tab.
document.addEventListener('click', (e) => {
  const a = e.target.closest && e.target.closest('a[data-view]');
  if (!a || e.defaultPrevented || e.button !== 0 || e.ctrlKey || e.metaKey || e.shiftKey || e.altKey) return;
  const t = viewTarget(a.dataset.view, viewProject());
  if (!t) return;
  e.preventDefault();
  openViewer(t);
});
