// Shell: session, routing, live updates, the rail and the keyboard.
import { $, h, op, request, morph, onLeave, onUnauthorized, page, icon, mark, logo, avatar, agentName, clock, toast, fail, act, modal, drafts, closeMenus, wide, twoPane } from './lib.js';
import * as board from './board.js';
import * as talk from './talk.js';
import * as activity from './activity.js';
import * as rules from './rules.js';
import * as setup from './setup.js';
import { loginScreen, joinScreen } from './auth.js';

const VIEWS = { __proto__: null, board, talk, activity, rules, setup };
const NAV = [['board', 'Board', '#/', 'b'], ['talk', 'Talk', '#/talk', 't'], ['activity', 'Activity', '#/activity', 'a'], ['rules', 'Rules', '#/rules', 'r'], ['setup', 'Setup', '#/setup/projects', 's']];
const store = (k, v) => { try { return v === undefined ? localStorage.getItem(k) : localStorage.setItem(k, v); } catch { return null; } };

export const app = {
  me: null, status: null, data: null, route: { view: 'board' },
  project: store('agentboard.project') || null,
  query: '', sheet: false, stream: null, live: true,
  refresh: () => refresh(),
  render: () => render(),
  go: hash => { if (location.hash === hash) refresh(); else location.hash = hash; },
  setProject,
};

function parseRoute() {
  const [a = '', b = ''] = location.hash.replace(/^#\/?/, '').split('/').map(decodeURIComponent);
  if (a === 'p') return { view: 'board', project: b };
  if (a === 'c') return { view: 'board', claim: Number(b) };
  if (a === 'talk') return { view: 'talk', thread: Number(b) || null };
  if (a === 'setup') return { view: 'setup', section: b || 'projects' };
  if (VIEWS[a]) return { view: a };
  return { view: 'board', home: true };
}

function setProject(id) {
  app.project = id || null;
  store('agentboard.project', app.project || '');
  if (app.route.view === 'board') app.go(app.project ? `#/p/${encodeURIComponent(app.project)}` : '#/');
  else refresh();
}

// ---- data ----
let sequence = 0;
async function refresh() {
  if (!app.me) return;
  const seq = ++sequence;
  try {
    const status = await op('status', {});
    if (app.project && !status.projects.some(p => p.id === app.project)) app.project = null;
    announceWaiting(status.waiting || []);
    app.status = status;
    const data = await VIEWS[app.route.view].load(app);
    if (seq !== sequence) return;
    app.data = data;
    app.failed = null;
  } catch (e) {
    if (seq !== sequence || e.status === 401) return;
    if (app.data) return fail(e);
    app.failed = e;
  }
  render();
}

function announceWaiting(waiting) {
  if (!app.status) return;
  const known = new Set((app.status.waiting || []).map(m => m.id));
  const fresh = waiting.find(m => !known.has(m.id));
  if (fresh) $('#announce').textContent = `${fresh.from.name} needs you: ${fresh.subject || fresh.body}`;
}

// ---- shell ----
function awayInfo(p) {
  return p.away || null; // {since, note}
}

function presence() {
  const me = app.me.person.id;
  const people = app.status?.people || [];
  const mine = people.find(p => p.id === me) || app.me.person;
  return h('section.presence', { 'aria-label': 'Who is here' },
    h('h2.label', 'Who is here'),
    h('ul', people.map(p => {
      const away = awayInfo(p);
      return h('li', { 'data-key': p.id },
        avatar(p.id, p.name),
        h('span.who', h('span', p.name, p.id === me ? h('em', ' you') : null),
          h('small', away ? `away${away.note ? `: ${away.note}` : ''}` : p.sessions?.length ? `${p.sessions.length} ${p.sessions.length === 1 ? 'agent' : 'agents'} running` : 'no agent running')),
        h('span.dots', (p.sessions || []).map(s => {
          const tip = `${agentName(s.agent)} · ${s.repo || 'no repo'} · since ${clock(s.started)}`;
          return h('span', { 'data-key': s.id, role: 'img', tabindex: '0', 'aria-label': tip, 'data-tip': tip }, mark(s.agent));
        })));
    })),
    h('label.switch',
      h('input', { type: 'checkbox', role: 'switch', checked: !!mine.away, onchange: e => {
        const box = e.currentTarget;
        act(box, async () => { await op('away', { on: box.checked }); toast(box.checked ? 'Marked as away' : 'Welcome back'); }).then(() => refresh());
      } }),
      h('span.track'), h('span', 'I’m away')));
}

function projectList() {
  const projects = app.status?.projects || [];
  const total = app.status?.claims.length || 0;
  const row = (id, name, n) => h('li', { 'data-key': id || '*' },
    h('button', { type: 'button', 'aria-current': (app.project || null) === id ? 'true' : null, onclick: () => { app.sheet = false; setProject(id); } },
      h('span', name), h('span.count', { title: `${n} active ${n === 1 ? 'claim' : 'claims'}` }, n)));
  return h('nav.projects', { 'aria-label': 'Projects' },
    h('header', h('h2.label', 'Projects'), h('a', { href: '#/setup/projects', onclick: () => { app.sheet = false; } }, 'Manage')),
    h('ul', row(null, 'Everything', total), projects.map(p => row(p.id, p.name, p.claims))));
}

const THEMES = ['auto', 'light', 'dark'];
function applyTheme() {
  const t = store('agentboard.theme') || 'auto';
  if (t === 'auto') delete document.documentElement.dataset.theme;
  else document.documentElement.dataset.theme = t;
  return t;
}

function rail() {
  const waiting = (app.status?.waiting || []).length;
  return h('header.rail', { 'data-key': 'rail', class: app.sheet ? 'open' : '' },
    h('div.brand',
      h('a.home', { href: '#/', title: 'To the board' }, logo()),
      app.me.board.name === 'Agent Board' ? null : h('span.boardname', app.me.board.name),
      h('button.iconbtn.sheet-toggle', { type: 'button', 'aria-label': 'Projects and people', 'aria-expanded': app.sheet ? 'true' : 'false', onclick: () => { app.sheet = !app.sheet; render(); } }, icon(app.sheet ? 'close' : 'people'))),
    h('div.sheet',
      projectList(),
      presence(),
      h('div.railfoot',
        app.live ? null : h('p.offline', 'Reconnecting…'),
        h('button.link', { type: 'button', onclick: () => {
          const next = THEMES[(THEMES.indexOf(applyTheme()) + 1) % 3];
          store('agentboard.theme', next); applyTheme(); render();
        } }, `Theme: ${store('agentboard.theme') || 'auto'}`),
        h('button.link', { type: 'button', onclick: help }, 'Shortcuts'),
        h('button.link', { type: 'button', onclick: async () => { await request('/api/logout', {}).catch(() => {}); signedOut(); } }, 'Sign out'))),
    h('nav.views', { 'aria-label': 'Views' }, h('ul', NAV.map(([id, label, href]) => h('li',
      h('a', { href: id === 'board' && app.project ? `#/p/${encodeURIComponent(app.project)}` : href, 'aria-current': app.route.view === id ? 'page' : null, onclick: () => { app.sheet = false; } },
        icon(id), h('span', label),
        id === 'board' && waiting ? h('b.badge', { title: `${waiting} waiting for you` }, waiting) : null))))));
}

function render() {
  if (!app.me) return;
  const view = app.data && !app.failed ? VIEWS[app.route.view].render(app.data, app)
    : h('div.view', { 'data-key': 'pending' }, app.failed
      ? h('div.empty', h('h3', 'The board did not answer'), h('p', app.failed.message), h('button.btn', { type: 'button', onclick: refresh }, 'Try again'))
      : h('p.boot', 'Loading…'));
  const side = rail();
  side.inert = !!(app.route.claim && app.data?.open) && !wide.matches;
  const next = h('div.shell', { 'data-key': 'shell' }, side, h('main', { id: 'main', tabindex: '-1' }, view));
  const root = $('#app');
  const shell = morph(root.firstElementChild, next);
  shell.firstElementChild.inert = side.inert;
  VIEWS[app.route.view].after?.(app);
}

// A ticket that was just finished is stamped, then folds away.
onLeave(el => {
  if (!el.classList.contains('ticket') || !app.data?.finished?.has(Number(el.dataset.claim))) return false;
  el._leaving = true;
  el.removeAttribute('data-key');
  el.inert = true;
  el.append(h('span.stamp.done.slam', 'Done'));
  el.classList.add('leaving');
  setTimeout(() => el.remove(), 1500);
  return true;
});

// ---- live updates ----
let timer;
const soon = () => { clearTimeout(timer); timer = setTimeout(refresh, 200); };
function listen() {
  app.stream?.close();
  const es = new EventSource(`/api/events?page=${encodeURIComponent(page.get())}`);
  es.addEventListener('change', soon);
  es.onopen = () => { if (!app.live) { app.live = true; soon(); render(); } };
  es.onerror = () => {
    if (app.live) { app.live = false; render(); }
    // A refused stream is not retried by the browser; ask again, which also finds an ended sign-in.
    if (es.readyState === EventSource.CLOSED) setTimeout(() => { if (app.stream === es) { listen(); refresh(); } }, 5000);
  };
  app.stream = es;
}

// ---- session ----
function signedOut() {
  app.stream?.close();
  app.me = app.status = app.data = app.stream = null;
  page.set('');
  drafts.clear();
  document.querySelectorAll('dialog').forEach(d => d.close());
  document.title = 'Sign in · Agent Board';
  $('#app').replaceChildren(loginScreen(start));
}
onUnauthorized(() => { if (app.me) signedOut(); });

// `agentboard open` signs in through a link that ends in #/in/<proof>. Any site can send the browser
// to such an address, so a proof the board doesn't accept must not replace one that works.
let offered = location.hash.match(/^#\/in\/(\w+)$/)?.[1];
if (offered) history.replaceState(null, '', '/');
async function whoAmI() {
  const me = () => request('/api/me', undefined, { quiet401: true });
  if (!offered) return me();
  const kept = page.get();
  page.set(offered);
  offered = null;
  try { return await me(); } catch (e) {
    page.set(kept);
    if (e.status === 401 && kept) return me();
    throw e;
  }
}

async function start() {
  try {
    app.me = await whoAmI();
  } catch (e) {
    if (e.status === 401) return signedOut();
    $('#app').replaceChildren(h('div.gate', h('div.empty', h('h3', 'The board did not answer'), h('p', e.message), h('button.btn', { type: 'button', onclick: start }, 'Try again'))));
    return;
  }
  $('#app').replaceChildren(h('div'));
  app.live = true;
  listen();
  route();
}

function route() {
  if (!app.me) return;
  const prev = app.route;
  app.route = parseRoute();
  const r = app.route;
  if (r.project !== undefined) { app.project = r.project || null; store('agentboard.project', app.project || ''); }
  else if (r.home) { if (app.project && !prev.claim) { history.replaceState(null, '', `#/p/${encodeURIComponent(app.project)}`); } }
  const changed = prev.view !== r.view || prev.section !== r.section;
  if (changed) { app.data = null; app.query = ''; VIEWS[prev.view].leave?.(app); }
  app.sheet = false;
  document.title = `${NAV.find(n => n[0] === r.view)[1]} · Agent Board`;
  render();
  if (changed) window.scrollTo(0, 0);
  refresh();
}

// ---- keyboard ----
function help() {
  if ($('dialog[open]')) return;
  const rows = [['c', 'Claim a task'], ['n', 'New message'], ['g then b', 'Board'], ['g then t', 'Talk'], ['g then a', 'Activity'], ['g then r', 'Rules'], ['g then s', 'Setup'], ['/', 'Filter this view'], ['Ctrl or Cmd + Enter', 'Send'], ['Esc', 'Close'], ['?', 'This list']];
  modal('Keyboard shortcuts', () => h('dl.keys', rows.map(([k, v]) => h('div', h('dt', h('kbd', k)), h('dd', v)))));
}
let pending = 0;
document.addEventListener('keydown', e => {
  if (!app.me || e.ctrlKey || e.metaKey || e.altKey) return;
  if (e.key === 'Escape') {
    if ($('dialog[open]') || closeMenus()) return;
    if (app.sheet) { app.sheet = false; render(); }
    else if (app.route.claim) board.closeDrawer(app);
    return;
  }
  if (e.target.matches('input, textarea, select') || $('dialog[open]')) return;
  if (pending && Date.now() - pending < 1200) {
    const hit = NAV.find(n => n[3] === e.key);
    pending = 0;
    if (hit) { e.preventDefault(); app.go(hit[2]); return; }
  }
  if (e.key === 'g') pending = Date.now();
  else if (e.key === 'c') { e.preventDefault(); board.claimTask(app); }
  else if (e.key === 'n') { e.preventDefault(); talk.newMessage(app); }
  else if (e.key === '/') { const f = $('[data-filter]'); if (f) { e.preventDefault(); f.focus(); } }
  else if (e.key === '?') help();
});

document.addEventListener('visibilitychange', () => { if (!document.hidden && app.me) refresh(); });
window.addEventListener('hashchange', route);
[wide, twoPane].forEach(q => q.addEventListener('change', () => { if (app.me) refresh(); }));
setInterval(() => { if (app.me && !document.hidden && app.data) render(); }, 30000);
$('.skip').addEventListener('click', e => { e.preventDefault(); $('#main')?.focus(); });

applyTheme();
if (location.pathname === '/join') {
  document.title = 'Join · Agent Board';
  joinScreen(location.hash.slice(1)).then(el => $('#app').replaceChildren(el));
} else start();
