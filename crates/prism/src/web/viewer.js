// The in-app viewer: a web page or a project's HTML file over the whole window, with the title or
// address, "Open in browser" and an X at the top right (Escape closes it on a computer).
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

// `/open X`, a link, a file: what to show. A project file is a path inside the project.
function viewTarget(text, project) {
  const t = String(text || '').trim().replace(/^<|>$/g, '');
  if (isWebUrl(t)) return { url: t };
  if (/^[a-z][a-z0-9+.-]*:/i.test(t) && !/^[a-z]:[\\/]/i.test(t)) return null;
  if (!t || !project) return null;
  let rel = t.replace(/\\/g, '/').replace(/^\.\//, '');
  const root = project.replace(/\\/g, '/').replace(/\/$/, '');
  if (rel.startsWith(root + '/')) rel = rel.slice(root.length + 1);
  if (rel.startsWith('/')) return null;
  return { path: project, file: rel };
}

function viewSrc(t) {
  return t.url ? t.url : `/api/view?path=${encodeURIComponent(t.path)}&file=${encodeURIComponent(t.file)}`;
}

function closeViewer() {
  if (!viewer.el) return;
  clearTimeout(viewer.timer);
  if (viewer.probe) viewer.probe.remove();
  viewer.probe = null;
  if (viewer.pdf) URL.revokeObjectURL(viewer.pdf);
  viewer.pdf = null;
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
  body.replaceChildren(h('div', { class: 'app-web-refused', role: 'status' },
    h('p', {}, why),
    h('button', { class: 'ui-btn ui-btn-primary', type: 'button', onclick: () => openOutside(src) }, 'Open in browser')));
}

// t: { url } for a web page, { path, file } for a project file; `source` shows a file's text.
function openViewer(t, source) {
  if (!t) return;
  closeViewer();
  const src = viewSrc(t);
  const title = t.url ? (t.title || t.url.replace(/^https?:\/\//i, '').split(/[/?#]/)[0]) : t.file.split('/').pop();
  const sub = t.url || t.file;
  viewer.back = document.activeElement;
  const close = h('button', { class: 'ui-btn ui-btn-quiet app-web-x', type: 'button', 'aria-label': 'Close',
    html: '<svg class="app-icon" viewBox="0 0 24 24" aria-hidden="true"><path d="M6 6l12 12M18 6L6 18"/></svg>' });
  close.addEventListener('click', closeViewer);
  const frame = h('iframe', { class: 'app-web-frame', title, referrerpolicy: 'no-referrer' });
  if (t.url) {
    // Someone else's site, in its own origin; it may not move this app's window.
    frame.setAttribute('sandbox', 'allow-scripts allow-same-origin allow-forms allow-popups allow-popups-to-escape-sandbox');
  } else {
    frame.setAttribute('sandbox', 'allow-scripts');
  }
  const body = h('div', { class: 'app-web-body' }, frame);
  const bar = h('div', { class: 'app-web-bar' },
    h('div', { class: 'app-web-title' }, h('strong', {}, title), h('span', { class: 'app-web-sub', title: sub }, sub)),
    source && !t.url ? h('button', { class: 'ui-btn ui-btn-quiet', type: 'button', onclick: () => { closeViewer(); source(); } }, 'Source') : null,
    h('button', { class: 'ui-btn ui-btn-quiet app-web-out', type: 'button', onclick: () => openOutside(src) }, 'Open in browser'),
    close);
  const el = h('div', { class: 'app-web', role: 'dialog', 'aria-modal': 'true', 'aria-label': `Viewing ${title}` }, bar, body);
  el.addEventListener('keydown', (e) => { if (e.key === 'Escape') { e.preventDefault(); closeViewer(); } });
  viewer.el = el;
  document.body.append(el);
  document.body.classList.add('app-viewing');
  let loaded = false;
  frame.addEventListener('load', () => { loaded = true; });
  if (t.url) {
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
  }
  viewer.timer = setTimeout(() => {
    if (viewer.el === el && !loaded) viewRefused(body, src, "This page didn't load here. Open it in your browser instead.");
  }, VIEW_WAIT_MS);
  // Browser PDF readers cannot run as plug-ins in a sandboxed HTML frame.
  // Keep HTML confined. Only hand a PDF blob to the browser's own reader.
  if (!t.url && /\.pdf$/i.test(t.file)) {
    fetch(src).then(async response => {
      if (!response.ok || response.headers.get('content-type') !== 'application/pdf') throw new Error();
      const blob = await response.blob();
      if (viewer.el !== el) return;
      viewer.pdf = URL.createObjectURL(blob);
      frame.removeAttribute('sandbox');
      frame.src = viewer.pdf;
    }).catch(() => {
      if (viewer.el === el) viewRefused(body, src, "This page didn't load here. Open it in your browser instead.");
    });
  } else frame.src = src;
  close.focus();
}

// Escape from anywhere on a computer (the frame keeps its own keys while it has focus).
document.addEventListener('keydown', (e) => { if (e.key === 'Escape' && viewer.el) { e.preventDefault(); closeViewer(); } });

// A click on a link in an answer: web pages and the project's HTML files open in the viewer.
// Ctrl/Cmd-click and the middle button keep the browser's own new tab.
document.addEventListener('click', (e) => {
  const a = e.target.closest && e.target.closest('a[data-view]');
  if (!a || e.defaultPrevented || e.button !== 0 || e.ctrlKey || e.metaKey || e.shiftKey || e.altKey) return;
  const project = (typeof chat !== 'undefined' && chat.path) || (typeof app !== 'undefined' && app.project) || '';
  const t = viewTarget(a.dataset.view, project);
  if (!t) return;
  e.preventDefault();
  openViewer(t);
});
