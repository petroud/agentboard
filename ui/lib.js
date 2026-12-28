// Helpers that every view uses: DOM, API, time, people, icons, Markdown and dialogs.
//
// The UI has no framework. `h` makes elements, and `morph` changes the page to match a new tree. So a view can
// render everything again after each change, and the reader keeps the focus, the scroll position and typed text.
import { BUBBLE, BARS } from './logo.js';
import { MARKS } from './marks.js';

const HANDLERS = ['onclick', 'onsubmit', 'oninput', 'onchange', 'onkeydown'];
/** Draft name → typed text. It survives when a dialog or a view closes. */
export const drafts = new Map();

/**
 * Makes an element: h('div.a.b', {props}, ...children). It never parses text as HTML, so text from other people
 * is safe here. A prop that starts with `on` is an event handler. `draft` is a name in `drafts` that keeps what
 * the person types.
 */
export function h(spec, props, ...kids) {
  if (props == null || typeof props !== 'object' || props instanceof Node || Array.isArray(props)) {
    kids.unshift(props);
    props = {};
  }
  const [tag, ...classes] = spec.split('.');
  const el = document.createElement(tag || 'div');
  if (classes.length) el.className = classes.join(' ');
  append(el, kids);
  let value, checked;
  for (const [k, v] of Object.entries(props)) {
    if (v == null || v === false) continue;
    if (k === 'class') el.className = (el.className + ' ' + v).trim();
    else if (k === 'value') value = String(v);
    else if (k === 'checked') checked = true;
    else if (k === 'draft') el.dataset.draft = v;
    else if (k.startsWith('on')) el[k] = v;
    else el.setAttribute(k, v === true ? '' : v);
  }
  const draft = props.draft;
  if (draft) {
    value = drafts.get(draft) ?? value ?? '';
    el.addEventListener('input', e => drafts.set(draft, e.target.value));
  }
  if (value !== undefined) {
    if (tag.startsWith('input') && !draft) el.defaultValue = value; // form.reset() restores this value
    el.value = value;
    el._v = value; // `morph` compares this, see there
  }
  if (el.type === 'checkbox' || el.type === 'radio') { el.checked = !!checked; el._c = !!checked; }
  return el;
}
function append(el, kids) {
  for (const k of kids) {
    if (k == null || k === false || k === true) continue;
    if (Array.isArray(k)) append(el, k);
    else el.append(k instanceof Node ? k : String(k));
  }
}

/**
 * Changes the node `old` so that it looks like `next`. It keeps the existing nodes, and so also the focus, typed
 * text, scroll positions and open menus. Nodes with the same `data-key` belong together, even if they moved.
 */
export function morph(old, next) {
  if (old.nodeType !== next.nodeType || old.nodeName !== next.nodeName || keyOf(old) !== keyOf(next)) {
    old.replaceWith(next);
    return next;
  }
  if (old.nodeType === 3) {
    if (old.data !== next.data) old.data = next.data;
    return old;
  }
  if (old.nodeType !== 1) return old;
  for (const a of [...old.attributes]) {
    if (!next.hasAttribute(a.name) && a.name !== 'open' && a.name !== 'style') old.removeAttribute(a.name);
  }
  for (const a of next.attributes) {
    if (old.getAttribute(a.name) !== a.value) old.setAttribute(a.name, a.value);
  }
  for (const p of HANDLERS) old[p] = next[p];
  morphChildren(old, next);
  // `_v` and `_c` are the value and the check mark that we rendered last. Set a control only when our own value
  // changed, so that a refresh does not overwrite what the person types.
  if ('_v' in next && (old._v !== next._v || (old.nodeName === 'SELECT' && !old.matches(':focus')))) { old.value = next._v; old._v = next._v; }
  if ('_c' in next) { old.checked = next._c; old._c = next._c; }
  return old;
}
const keyOf = n => (n.nodeType === 1 ? n.getAttribute('data-key') : null);
function morphChildren(old, next) {
  const keyed = new Map();
  for (const c of old.childNodes) if (keyOf(c)) keyed.set(keyOf(c), c);
  const wanted = [...next.childNodes];
  const used = new Set();
  let cursor = old.firstChild;
  const skip = () => { while (cursor && (used.has(cursor) || cursor._leaving)) cursor = cursor.nextSibling; };
  for (const n of wanted) {
    skip();
    const key = keyOf(n);
    let match = key ? keyed.get(key) : null;
    if (!key) {
      while (cursor && keyOf(cursor)) cursor = cursor.nextSibling;
      if (cursor && cursor.nodeName === n.nodeName) match = cursor;
    }
    if (match && !used.has(match) && match.nodeName === n.nodeName) {
      if (match !== cursor) old.insertBefore(match, cursor);
      else cursor = cursor.nextSibling;
      used.add(morph(match, n));
    } else {
      old.insertBefore(n, cursor);
      used.add(n);
    }
  }
  for (const c of [...old.childNodes]) {
    if (used.has(c) || c._leaving) continue;
    if (c.nodeType === 1 && leaveHook(c)) continue;
    c.remove();
  }
}
/** Lets app.js animate a node that leaves the page. If the hook returns true, it removes the node itself. */
let leaveHook = () => false;
export const onLeave = fn => { leaveHook = fn; };

export const $ = (sel, root = document) => root.querySelector(sel);

/** An error from the board. `code` is one of the codes in docs/api.md. Status 0 means that no answer came. */
export class ApiError extends Error {
  constructor(status, body) {
    super(body?.error?.message || `The board answered ${status}`);
    this.status = status;
    this.code = body?.error?.code;
    this.data = body?.error?.data;
  }
}
let unauthorized = () => {};
export const onUnauthorized = fn => { unauthorized = fn; };

// The proof that a request comes from our own page. The cookie alone is not enough, because any program on this
// computer can see it. See `page` in src/server.rs.
export const page = {
  get: () => { try { return localStorage.getItem('agentboard.page') || ''; } catch { return ''; } },
  set: v => { try { if (v) localStorage.setItem('agentboard.page', v); else localStorage.removeItem('agentboard.page'); } catch { /* a private window can refuse storage */ } },
};

/**
 * Sends a request to the board: POST if there is a body, otherwise GET. After a 401, the page goes back to the
 * sign-in screen, unless `quiet401` is set.
 */
export async function request(path, body, { quiet401 = false } = {}) {
  const init = { headers: { 'X-Agentboard': page.get() || 'none' }, credentials: 'same-origin' };
  if (body !== undefined) {
    init.method = 'POST';
    init.headers['Content-Type'] = 'application/json';
    init.body = JSON.stringify(body);
  }
  let res;
  try { res = await fetch(path, init); } catch { throw new ApiError(0, { error: { message: 'The board cannot be reached. Check that it is running.' } }); }
  const json = await res.json().catch(() => null);
  if (!res.ok || !json || json.ok === false) {
    if (res.status === 401 && !quiet401) unauthorized();
    throw new ApiError(res.status, json);
  }
  // Operations and /api/join answer {ok, data}. /api/me and /api/invite answer the object itself.
  return 'ok' in json ? json.data : json;
}
/** Runs an operation. docs/api.md lists them all. */
export const op = (name, args = {}) => request(`/api/op/${name}`, args);

// ---- time ----
const now = () => Date.now() / 1000;
/** How long something took, in words. */
export function span(from, to = now()) {
  const s = Math.max(0, to - from);
  if (s < 60) return 'under 1 min';
  if (s < 3600) return `${Math.floor(s / 60)} min`;
  if (s < 86400) return `${Math.floor(s / 3600)} h`;
  return `${Math.floor(s / 86400)} d`;
}
export const clock = ts => new Date(ts * 1000).toLocaleTimeString('en-GB', { hour: '2-digit', minute: '2-digit' });
export function day(ts) {
  const d = new Date(ts * 1000), t = new Date();
  if (d.toDateString() === t.toDateString()) return 'Today';
  t.setDate(t.getDate() - 1);
  if (d.toDateString() === t.toDateString()) return 'Yesterday';
  return d.toLocaleDateString('en-GB', { weekday: 'long', day: 'numeric', month: 'long' });
}
export const when = ts => {
  if (day(ts) === 'Today') return clock(ts);
  // For a date more than half a year away, show the year in place of the hour.
  const far = Math.abs(ts - now()) > 180 * 86400;
  const date = new Date(ts * 1000).toLocaleDateString('en-GB', { day: 'numeric', month: 'short', ...(far ? { year: 'numeric' } : {}) });
  return far ? date : `${date} ${clock(ts)}`;
};
export const time = (ts, text = when(ts)) => h('time', { datetime: new Date(ts * 1000).toISOString(), title: new Date(ts * 1000).toLocaleString('en-GB') }, text);

// ---- people, agents, repos ----
export const AGENTS = { __proto__: null, claude: 'Claude', codex: 'Codex', antigravity: 'Antigravity', opencode: 'opencode', mcp: 'MCP agent' };
export const agentName = a => AGENTS[a] || a || 'agent';
/** Turns a text into a number. It gives each person the same colour everywhere. */
export function hash(s) {
  let n = 0;
  for (const c of String(s)) n = (n * 31 + c.codePointAt(0)) >>> 0;
  return n;
}
/** The logo of an agent or a chat service. An unknown agent gets the logo of MCP. */
export const mark = name => { const [box, d] = MARKS[name] || MARKS.mcp; return svg(box, 'mark', [[d]]); };
/** A person's initial in a circle, or the logo of an agent. The name beside it says whose agent it is. */
export function avatar(person, name, agent = null) {
  return agent ? h('span.avatar.is-agent', { title: `${name || person}’s ${agentName(agent)}`, 'aria-hidden': 'true' }, mark(agent))
    : h(`span.avatar.hue-${hash(person) % 8}`, { 'aria-hidden': 'true' }, (name || person || '?').slice(0, 1).toUpperCase());
}
const owned = (name, agent) => [name, agent ? h('span.sr', `’s ${agentName(agent)}`) : null];
/** A name for use beside an avatar. Screen readers also get the name of the agent. */
export const nameOf = (name, agent) => h('strong', { title: agent ? `${name}’s ${agentName(agent)}` : null }, owned(name, agent));
/** A name for use in a text, with the logo of the agent. */
export const who = (name, agent) => h('span.who-inline', { title: agent ? `${name}’s ${agentName(agent)}` : null }, agent ? mark(agent) : null, owned(name, agent));
/** Lets only web addresses through, so that a link can't run a script. */
export const safeUrl = u => (typeof u === 'string' && /^https?:\/\//i.test(u) ? u : null);
export const ext = (url, ...kids) => (safeUrl(url) ? h('a', { href: url, target: '_blank', rel: 'noopener noreferrer' }, ...kids) : h('span', ...kids));

// ---- icons (paths on a grid of 24 by 24, app.css draws the lines) ----
const ICONS = {
  board: 'M3 6h18v4a2 2 0 0 0 0 4v4H3v-4a2 2 0 0 0 0-4z M9 6v2 M9 11v2 M9 16v2',
  talk: 'M4 5h16v11H10l-5 4v-4H4z M8 9h8 M8 12h5',
  activity: 'M3 12h4l3-7 4 14 3-7h4',
  rules: 'M4 6l1.5 1.5L8 5 M11 6h9 M4 12l1.5 1.5L8 11 M11 12h9 M4 18l1.5 1.5L8 17 M11 18h9',
  setup: 'M4 7h9 M17 7h3 M4 17h3 M11 17h9 M15 4.5v5 M9 14.5v5',
  plus: 'M12 5v14 M5 12h14',
  close: 'M6 6l12 12 M18 6L6 18',
  check: 'M5 13l4 4L19 7',
  copy: 'M9 9h11v11H9z M15 9V4H4v11h5',
  back: 'M19 12H5 M11 6l-6 6 6 6',
  send: 'M4 12l16-8-6 16-3-6z M11 14l9-10',
  people: 'M9 11a3.5 3.5 0 1 0 0-7 3.5 3.5 0 0 0 0 7z M2.5 20c.5-4 3-6 6.500-6s6 2 6.500 6 M16 4.500a3.500 3.500 0 0 1 0 6.500 M18 14.500c2 1 3.200 3 3.500 5.500',
  moon: 'M20 14.500A8.500 8.500 0 0 1 9.500 4a8.500 8.500 0 1 0 10.500 10.500z',
  search: 'M11 18a7 7 0 1 0 0-14 7 7 0 0 0 0 14z M16 16l5 5',
  alert: 'M12 4l9 16H3z M12 10v4 M12 17v.500',
  hash: 'M9 4L7 20 M17 4l-2 16 M4 9h16 M3 15h16',
  more: 'M5 12h.01 M12 12h.01 M19 12h.01',
  trash: 'M5 7h14 M10 7V4h4v3 M7 7l1 13h8l1-13 M10.5 11v5 M13.5 11v5',
  key: 'M8 19a4.500 4.500 0 1 0 0-9 4.500 4.500 0 0 0 0 9z M11.500 11.500L20 3 M16 7l3 3',
};
const NS = 'http://www.w3.org/2000/svg';
function svg(viewBox, cls, paths) {
  const s = document.createElementNS(NS, 'svg');
  s.setAttribute('viewBox', viewBox);
  s.setAttribute('class', cls);
  s.setAttribute('aria-hidden', 'true');
  for (const [d, extra] of paths) {
    const p = document.createElementNS(NS, 'path');
    p.setAttribute('d', d);
    for (const [k, v] of Object.entries(extra || {})) p.setAttribute(k, v);
    s.append(p);
  }
  return s;
}
export const icon = name => svg('0 0 24 24', 'icon', [[ICONS[name]]]);
export const logo = () => h('span.logo', svg('0 0 24 24', 'sign', [[BUBBLE], [BARS, { class: 'bars' }]]), 'Agent Board');

// ---- Markdown, as DOM nodes ----
// In this order: code, bold, two forms of italic, a link, a bare address.
const INLINE = /(`[^`\n]+`)|\*\*([^\n]+?)\*\*|(?<![\w*])\*([^*\s][^*\n]*?)\*(?![\w*])|(?<!\w)_([^_\n]+?)_(?!\w)|\[([^\]\n]+)\]\(([^)\s]+)\)|(https?:\/\/[^\s<>()]*[^\s<>().,;:!?'"])/g;
function inline(text) {
  const out = [];
  let last = 0;
  for (const m of text.matchAll(INLINE)) {
    out.push(text.slice(last, m.index));
    last = m.index + m[0].length;
    if (m[1]) out.push(h('code', m[1].slice(1, -1)));
    else if (m[2]) out.push(h('strong', inline(m[2])));
    else if (m[3] || m[4]) out.push(h('em', inline(m[3] || m[4])));
    else if (m[5]) out.push(safeUrl(m[6]) ? ext(m[6], inline(m[5])) : m[0]);
    else out.push(ext(m[7], m[7]));
  }
  out.push(text.slice(last));
  return out;
}
/** Shows the common parts of Markdown. It makes nodes and no HTML text, so a message can't add markup of its own. */
export function markdown(src) {
  const root = h('div.md');
  const lines = String(src || '').replace(/\r\n?/g, '\n').split('\n');
  const item = /^\s*(?:[-*+]|(\d+)[.)])\s+(.*)$/;
  for (let i = 0; i < lines.length;) {
    const line = lines[i];
    if (!line.trim()) { i++; continue; }
    if (line.startsWith('```')) {
      const code = [];
      for (i++; i < lines.length && !lines[i].startsWith('```'); i++) code.push(lines[i]);
      i++;
      root.append(h('pre', { tabindex: '0' }, h('code', code.join('\n'))));
    } else if (item.test(line)) {
      const ordered = !!line.match(item)[1];
      const list = h(ordered ? 'ol' : 'ul');
      for (let m; i < lines.length && (m = lines[i].match(item)) && !!m[1] === ordered; i++) list.append(h('li', inline(m[2])));
      root.append(list);
    } else if (/^#{1,6}\s/.test(line)) {
      root.append(h('p', h('strong', inline(line.replace(/^#+\s+/, '')))));
      i++;
    } else {
      const p = h('p');
      for (let first = true; i < lines.length && lines[i].trim() && !lines[i].startsWith('```') && !item.test(lines[i]); i++, first = false) {
        if (!first) p.append(h('br'));
        append(p, inline(lines[i]));
      }
      root.append(p);
    }
  }
  return root;
}

// ---- feedback ----
/** Shows a short note in the corner for some seconds. `kind` is info, warn or error. */
export function toast(text, kind = 'info', list = []) {
  const t = h(`div.toast.${kind}`, h('p', text), list.length ? h('ul', list.map(x => h('li', x))) : null,
    h('button.iconbtn', { type: 'button', 'aria-label': 'Dismiss', onclick: () => t.remove() }, icon('close')));
  $('#toasts').append(t);
  setTimeout(() => t.remove(), kind === 'info' ? 4000 : 12000);
}
/** Shows an error as a toast. If a house rule blocked the operation, it lists the rules. */
export function fail(e) {
  if (e.status === 401) return;
  const rules = e.code === 'blocked' ? (e.data?.rules || []).map(r => (typeof r === 'string' ? r : r.title)) : [];
  toast(rules.length ? 'A team rule stopped this.' : e.message, 'error', rules);
}
/**
 * Runs `fn` for a button or a form and shows an error as a toast. Returns true on success. `aria-busy` marks the
 * element meanwhile, so a second click does nothing.
 */
export async function act(el, fn) {
  if (el?.getAttribute('aria-busy')) return false;
  el?.setAttribute('aria-busy', 'true');
  try { await fn(); return true; } catch (e) { fail(e); return false; } finally { el?.removeAttribute('aria-busy'); }
}

/** Opens a dialog. `content` gets a function that closes it, and returns what is inside. */
export function modal(title, content, { wide = false } = {}) {
  const id = `dlg-${Math.random().toString(36).slice(2, 7)}`;
  const dlg = h(`dialog.modal${wide ? '.wide' : ''}`, { 'aria-labelledby': id });
  const close = () => dlg.close();
  dlg.append(h('header', h('h2', { id }, title), h('button.iconbtn', { type: 'button', 'aria-label': 'Close', onclick: close }, icon('close'))), content(close));
  dlg.addEventListener('close', () => dlg.remove());
  dlg.addEventListener('click', e => { if (e.target === dlg) close(); });
  document.body.append(dlg);
  dlg.showModal();
  return dlg;
}
/** Asks the person to confirm. Resolves to true, or to the typed text with `input`, or to null after a cancel. */
export function confirmBox({ title, text, input, confirm, danger = false }) {
  return new Promise(resolve => {
    let result = null;
    const dlg = modal(title, close => h('form', {
      onsubmit: e => { e.preventDefault(); result = input ? e.target.elements.note.value.trim() : true; close(); },
    },
    text ? h('p', text) : null,
    input ? field(input, h('textarea', { name: 'note', rows: 3 })) : null,
    h('div.actions', h('button.btn', { type: 'button', onclick: close }, 'Cancel'), h(`button.btn.${danger ? 'danger' : 'primary'}`, { type: 'submit' }, confirm))));
    dlg.addEventListener('close', () => resolve(result));
  });
}
export const field = (label, control, hint) => h('label.field', h('span', label), control, hint ? h('small', hint) : null);
export const select = (props, options) => h('select', props, options.map(([v, t]) => h('option', { value: v }, t)));

/** A command or key with a button that copies it. */
export function copyBlock(text, label = 'Copy') {
  return h('div.copy',
    h('pre', { tabindex: '0' }, h('code', text)),
    h('button.btn.small', {
      type: 'button', 'aria-label': `${label}: ${text.split('\n')[0]}`,
      onclick: async e => {
        const b = e.currentTarget;
        const pre = b.previousSibling;
        try { await navigator.clipboard.writeText(pre.textContent); toast('Copied'); }
        catch { getSelection().selectAllChildren(pre); toast('Selected. Press Ctrl or Cmd + C to copy.'); }
      },
    }, icon('copy'), 'Copy'));
}
/** A button that opens a list of actions. Each one is [label, run, danger?]. */
export function menu(label, items, content = label) {
  return h('details.menu', { 'data-key': `menu-${label}` },
    h('summary.btn', { 'aria-label': label }, content),
    h('div', items.filter(Boolean).map(([text, run, danger]) => h('button', { type: 'button', class: danger ? 'dangerlink' : null, onclick: e => { e.currentTarget.closest('details').open = false; run(e.currentTarget.closest('.menu').firstElementChild); } }, text))));
}
/** Closes the open menus, except the one that contains the node `except`. Returns true if one was open. */
export function closeMenus(except) {
  const open = [...document.querySelectorAll('details.menu[open]')].filter(m => !except || !m.contains(except));
  open.forEach(m => { m.open = false; });
  return open.length > 0;
}
document.addEventListener('click', e => closeMenus(e.target));

// `wide`: there is room for an opened ticket beside the board. `twoPane`: there is room for a conversation beside
// the list. app.css has the same widths.
export const wide = matchMedia('(min-width: 1240px)');
export const twoPane = matchMedia('(min-width: 761px)');
/**
 * Keeps a conversation at its newest message, unless the reader scrolled up. `_for` is the conversation that the
 * element showed last, and `_full` is how high it was then.
 */
export function stick(el, id) {
  if (!el) return;
  if (el._for !== id || el.scrollTop + el.clientHeight >= el._full - 40) el.scrollTop = el.scrollHeight;
  el._for = id;
  el._full = el.scrollHeight;
}
/** The text for a list with nothing in it. */
export const empty = (title, ...kids) => h('div.empty', h('h3', title), ...kids);
