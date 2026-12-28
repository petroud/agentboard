// The talk view: the list of conversations, their messages, and the forms to write one. A message also shows who
// read it and if its copies reached Slack and Discord. The board view uses many parts of this file too.
import { $, h, op, icon, mark, markdown, avatar, nameOf, who, agentName, time, when, act, toast, modal, field, select, drafts, empty, fail, twoPane, stick } from './lib.js';

export const TYPES = { ask: 'Question', request: 'Request', fyi: 'Note', alert: 'Urgent' };
const CHAT = { __proto__: null, slack: 'Slack', discord: 'Discord' };
const FILTERS = [['all', 'All'], ['waiting', 'Waiting'], ['tasks', 'Tasks'], ['talk', 'Talk']];
let filter = 'all';
let picked = null; // the conversation that we opened because the person did not choose one
const PAGE = 40;
let pages = 1; // how many pages of the list to load

/** The sender as plain text, for placeholders and screen readers. Elsewhere the page shows an agent by its logo. */
export const senderName = from => (from.kind === 'system' ? 'The board' : from.kind === 'agent' ? `${from.name}’s ${agentName(from.agent)}` : from.name);
const agentOf = from => (from.kind === 'agent' ? from.agent || 'mcp' : null);
export const face = from => avatar(from.person, from.name, agentOf(from));
export const sender = from => (from.kind === 'system' ? h('strong', 'The board') : nameOf(from.name, agentOf(from)));
const personName = (app, id) => app.status.people.find(p => p.id === id)?.name || id;
/** Who the message is for. Null if it is for everyone. */
const audience = (app, m) => {
  const self = m.from.kind === 'human' && m.to === m.from.person;
  const to = m.to && !self ? (m.to === app.me.person.id ? 'you' : personName(app, m.to)) : null;
  if (m.for === 'agents') return to ? `to ${to === 'you' ? 'your' : `${to}’s`} agents` : 'to agents';
  return to && m.type !== 'reply' ? `to ${to}` : null;
};
/** A tag that shows if a message is urgent, answered or still waiting. */
export const state = m => (m.type === 'alert' ? h('span.tag.alert', 'Urgent') : m.answer ? h('span.tag', icon('check'), 'Answered') : m.open ? h('span.tag.waiting', 'Waiting') : null);
export const taskTag = c => h('a.tag', { href: `#/c/${c.id}` }, c.key);

/** Who read a message. The sender and the person at this page don't count. */
function receipts(app, m) {
  const me = app.me.person.id;
  const seen = (m.reads || []).filter(r => !(r.person === m.from.person && r.kind === m.from.kind) && !(r.person === me && r.kind === 'human'))
    .sort((a, b) => a.ts - b.ts);
  if (!seen.length) return m.from.person === me ? h('span.seen', 'Not seen yet') : null;
  return h('span.seen', { title: seen.map(r => `${personName(app, r.person)}${r.kind === 'agent' ? `’s ${agentName(r.agent)}` : ''} ${when(r.ts)}`).join(', ') },
    icon('check'), 'Seen by ', seen.map((r, i) => [i ? ', ' : null, who(personName(app, r.person), r.kind === 'agent' ? r.agent || 'mcp' : null)]));
}
/** The copies of a message in Slack and Discord. */
function mirrors(m) {
  return (m.sync || []).map(s => {
    const name = `${CHAT[s.connector] || s.connector} ${s.channel}`;
    if (s.status === 'failed') {
      const why = s.error || 'no reason given';
      return h('button.mirror.failed', { type: 'button', 'data-tip': why, 'aria-label': `${name} failed: ${why}`, onclick: () => toast(`${name}: ${why}`, 'error') }, mark(s.connector), `${s.channel} failed`);
    }
    return h('span.mirror', { title: s.status === 'sent' ? `Copied to ${name}` : `On its way to ${name}` }, mark(s.connector), s.channel, s.status === 'sent' ? icon('check') : ' …');
  });
}

async function send(app, args, form, key) {
  const button = form.querySelector('[type=submit]');
  const ok = await act(button, async () => { await op('send', args); });
  if (ok) {
    if (key) drafts.delete(key);
    form.reset();
    await app.refresh();
  }
  return ok;
}
export const submitKeys = e => {
  if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) { e.preventDefault(); e.target.form.requestSubmit(); }
};
/** A form for one message. `args` goes to the `send` operation, and `key` is the name of the draft. */
export function replyForm(app, key, args, placeholder = 'Write a reply', rows = 1) {
  return h('form.reply', {
    'data-key': key,
    onsubmit: e => {
      e.preventDefault();
      const text = e.target.elements.text.value.trim();
      if (text) send(app, { ...args, text }, e.target, key);
    },
  },
  h('div.composer',
    h('textarea', { name: 'text', rows, draft: key, placeholder, 'aria-label': placeholder, onkeydown: submitKeys, required: true }),
    h('button.btn.primary', { type: 'submit', title: 'Ctrl or Cmd + Enter' }, icon('send'), h('span', 'Send'))));
}
/** The options of a question as buttons. */
export function options(app, m) {
  return h('div.options', { role: 'group', 'aria-label': 'Answers' }, m.options.map(o =>
    h('button.btn.option', { type: 'button', onclick: async e => {
      if (await act(e.currentTarget, () => op('send', { re: m.id, text: o }))) { toast(`Answered: ${o}`); app.refresh(); }
    } }, o)));
}

/** A change of the task, such as "finished", as a line between the messages. */
function happened(app, m, headed) {
  const started = m.type === 'task';
  const text = m.body && m.body !== m.subject ? `${m.subject}\n\n${m.body}` : m.subject;
  return h('li.happened', { 'data-key': `m${m.id}`, id: `m${m.id}` }, face(m.from), h('div',
    sender(m.from), started ? ' claimed this' : null, time(m.ts),
    started ? (headed && m.details ? h('p', m.details) : null) : markdown(text),
    !started && m.details ? h('details', { 'data-key': 'details' }, h('summary', 'For agents'), markdown(m.details)) : null,
    m.sync?.some(s => s.status === 'failed') ? h('footer.msg-foot', mirrors(m)) : null));
}
function messageItem(app, m, { mine, cont, last, headed }) {
  const mineOwn = m.from.person === app.me.person.id && m.from.kind === 'human';
  const both = m.body && m.body !== m.subject;
  const heading = both && !headed ? m.subject : null; // the header above shows the subject
  return h(`li.msg${mine ? '.mine' : ''}${cont ? '.cont' : ''}${m.from.kind === 'human' ? '.from-person' : '.from-agent'}`, { 'data-key': `m${m.id}`, id: `m${m.id}` },
    face(m.from),
    h('div.msg-main',
      h('header', { class: cont ? 'sr' : null }, sender(m.from), CHAT[m.from.via] ? h('span.meta', { title: `Written in ${CHAT[m.from.via]}` }, mark(m.from.via), h('span.sr', `in ${CHAT[m.from.via]}`)) : null, audience(app, m) ? h('span.meta', audience(app, m)) : null, time(m.ts), state(m)),
      h('div.bubble',
        heading ? h('p.subject', heading) : null,
        markdown(both ? m.body : m.subject || m.body),
        m.details ? h('details', { 'data-key': 'details' }, h('summary', 'For agents'), markdown(m.details)) : null,
        m.options?.length ? (m.answer ? h('p.chosen', icon('check'), m.answer.text) : mineOwn ? h('p.meta', `Choices: ${m.options.join(', ')}`) : options(app, m)) : null),
      h('footer.msg-foot', last || m.open || (mine && !(m.reads || []).length) ? receipts(app, m) : null, mirrors(m))));
}
/**
 * The messages of a conversation. You and your agents are on the right, and all others are on the left. If nobody
 * else takes part, your agents are on the left. Messages of one sender within 10 minutes share a header.
 */
export function conversation(app, messages, { headed = false } = {}) {
  const me = app.me.person.id;
  const said = messages.filter(m => m.type !== 'task' && m.type !== 'update');
  const others = said.some(m => m.from.person !== me && m.from.kind !== 'system');
  const isMine = m => m.from.person === me && (m.from.kind === 'human' || (others && m.from.kind === 'agent'));
  const same = (a, b) => a.from.person === b.from.person && a.from.kind === b.from.kind && a.from.agent === b.from.agent && b.ts - a.ts < 600;
  return h('ol.msgs', messages.map((m, i) => {
    if (!said.includes(m)) return happened(app, m, headed);
    const prev = messages[i - 1];
    return messageItem(app, m, { mine: isMine(m), cont: !!prev && said.includes(prev) && same(prev, m), last: m === said.at(-1), headed: headed && !i });
  }));
}

const marked = new Set(); // messages that we already reported as read
/** Tells the board which messages the person read. Messages in a hidden tab don't count. */
export function markRead(app, messages) {
  if (document.hidden) return;
  const me = app.me.person.id;
  const ids = messages.filter(m => !marked.has(m.id)
    && !(m.from.person === me && m.from.kind === 'human')
    && !(m.reads || []).some(r => r.person === me && r.kind === 'human')).map(m => m.id);
  if (!ids.length) return;
  ids.forEach(id => marked.add(id));
  op('read', { ids }).catch(e => { ids.forEach(id => marked.delete(id)); fail(e); });
}

/** The dialog for a new message. */
export function newMessage(app) {
  if ($('dialog[open]')) return;
  const me = app.me.person.id;
  const people = app.status.people.filter(p => p.id !== me);
  const projects = app.status.projects;
  const d = k => `new:${k}`;
  const remember = k => e => drafts.set(d(k), e.target.value);
  modal('New message', close => h('form', {
    onsubmit: async e => {
      e.preventDefault();
      const f = e.target.elements;
      const options = f.options.value.split('\n').map(s => s.trim()).filter(Boolean);
      const args = { text: f.text.value.trim(), type: f.type.value, for: f.for.value };
      if (f.to.value) args.to = f.to.value;
      if (f.project.value) args.project = f.project.value;
      if (options.length && args.type === 'ask') args.options = options;
      if (await send(app, args, e.target)) {
        ['text', 'options'].forEach(k => drafts.delete(d(k)));
        close();
        toast('Message sent');
      }
    },
  },
  h('div.row',
    field('To', select({ name: 'to' }, [['', 'Everyone'], ...people.map(p => [p.id, p.name])])),
    field('For', select({ name: 'for', value: 'people' }, [['people', 'People'], ['agents', 'Agents'], ['all', 'Both']])),
    field('Type', select({ name: 'type', value: 'ask', onchange: e => { e.target.form.querySelector('.choices').hidden = e.target.value !== 'ask'; } },
      ['ask', 'request', 'fyi', 'alert'].map(t => [t, TYPES[t]]))),
    field('Project', select({ name: 'project', value: app.project || projects[0]?.id || '' }, [...projects.map(p => [p.id, p.name]), ['', 'No project']]))),
  field('Message', h('textarea', { name: 'text', rows: 6, required: true, draft: d('text'), onkeydown: submitKeys, oninput: remember('text') }),
    ['The first line is the subject. Text below a line with ', h('code', '---'), ' is for agents.']),
  h('div.choices', field('Choices (optional, one per line)', h('textarea', { name: 'options', rows: 3, draft: d('options'), onkeydown: submitKeys }))),
  h('div.actions', h('span.meta', 'Ctrl or Cmd + Enter sends'), h('button.btn', { type: 'button', onclick: close }, 'Cancel'), h('button.btn.primary', { type: 'submit' }, icon('send'), 'Send'))), { wide: true });
}

/** Whether one of the texts contains what the person typed in the filter. */
export const matches = (app, ...texts) => !app.query || texts.filter(Boolean).join(' ').toLowerCase().includes(app.query.toLowerCase());
export const filterBox = (app, label) => h('label.filter', { 'data-key': 'filter' }, icon('search'),
  h('input', { type: 'search', 'data-filter': '1', value: app.query, placeholder: `${label}  /`, 'aria-label': label,
    oninput: e => { app.query = e.target.value; app.render(); },
    onkeydown: e => { if (e.key === 'Escape') { app.query = ''; e.target.value = ''; e.target.blur(); app.render(); } } }));

// ---- the view ----
export async function load(app) {
  const args = { filter, limit: PAGE };
  if (app.project) args.project = app.project;
  const loading = paged(args);
  // If there is room beside the list, open a conversation: the first one that waits for this person, or else the
  // latest one.
  if (!app.route.thread && !picked && twoPane.matches) {
    const { list } = await loading;
    picked = (list.find(m => app.status.waiting?.some(w => (w.thread || w.id) === m.id)) || list[0])?.id ?? null;
  }
  const id = shownId(app);
  const [{ list, more }, thread] = await Promise.all([loading, id ? op('thread', { id }).catch(e => { if (e.code === 'not_found') return { missing: true }; throw e; }) : null]);
  return { list, more, thread };
}
const shownId = app => app.route.thread || (twoPane.matches ? picked : null);
// Loads the pages of the list. Each page starts before the newest message of the last thread. The filter `waiting`
// has only one page.
async function paged(args) {
  const list = [];
  let more = false;
  for (let i = 0; i < pages; i++) {
    const page = await op('messages', i ? { ...args, before: list.at(-1).last?.id ?? list.at(-1).id } : args);
    list.push(...page);
    more = args.filter !== 'waiting' && page.length === PAGE;
    if (!more) break;
  }
  return { list, more };
}

function row(app, m) {
  const me = app.me.person.id;
  const unread = !(m.from.person === me && m.from.kind === 'human') && !(m.reads || []).some(r => r.person === me && r.kind === 'human');
  const active = shownId(app) === m.id || app.data.thread?.root?.id === m.id;
  return h('li', { 'data-key': `t${m.id}` },
    h('a.convo', { href: `#/talk/${m.id}`, 'aria-current': active ? 'true' : null, class: unread ? 'unread' : '' },
      face(m.from),
      h('span.convo-text',
        h('span.convo-top', sender(m.from), time(m.last?.ts ?? m.ts)),
        h('span.convo-subject', m.subject || m.body),
        h('span.convo-meta',
          m.open || m.type === 'alert' ? state(m) : null,
          (m.sync || []).some(s => s.status === 'failed') ? h('span.tag.alert', 'Not copied to chat') : null,
          m.claim ? h('span.tag', m.claim.key) : null,
          m.replies ? h('span.meta', `${m.replies} ${m.replies === 1 ? 'reply' : 'replies'}`) : null,
          unread ? h('span.sr', 'unread') : null))));
}

function threadHead(app, root) {
  const task = root.claim && app.status.claims.find(c => c.id === root.claim.id);
  const project = app.status.projects.find(p => p.id === root.project)?.name;
  return h('header.threadhead',
    h('a.iconbtn.backlink', { href: '#/talk', 'aria-label': 'Back to conversations' }, icon('back')),
    h('div', h('h2', root.subject || root.body),
      h('p', root.claim ? [taskTag(root.claim), root.type !== 'task' && task ? ` ${task.plain || task.what}` : project ? ` ${project}` : null] : project || 'No project')));
}

export function render(data, app) {
  const { list, more, thread } = data;
  const shown = list.filter(m => matches(app, m.subject, m.body, senderName(m.from), m.claim?.key));
  const open = shownId(app);
  const loaded = thread?.root && (thread.root.id === open || thread.replies.some(r => r.id === open));
  return h(`div.view.talk${app.route.thread ? '.has-thread' : ''}`, { 'data-key': 'talk' },
    h('section.convos', { 'aria-label': 'Conversations' },
      h('header.viewhead', h('h1', 'Talk'), h('button.btn', { type: 'button', title: 'Keyboard: n', onclick: () => newMessage(app) }, icon('plus'), 'New message')),
      h('div.tabs', { role: 'group', 'aria-label': 'Show' }, FILTERS.map(([id, label]) =>
        h('button', { type: 'button', 'aria-pressed': filter === id ? 'true' : 'false', onclick: () => { filter = id; pages = 1; app.refresh(); } }, label))),
      list.length > 6 || app.query ? filterBox(app, 'Filter conversations') : null,
      shown.length ? h('ul.convolist', shown.map(m => row(app, m)))
        : empty(app.query ? 'Nothing matches' : filter === 'waiting' ? 'Nothing is waiting' : 'No conversations yet',
          h('p', app.query ? 'Try fewer words.' : 'Agents and people write here. Start one with New message.')),
      more ? h('button.btn', { type: 'button', onclick: () => { pages++; app.refresh(); } }, 'Show older') : null),
    h('section.threadpane', { 'aria-label': 'Conversation' },
      !open ? empty('Nothing said yet', h('p', 'Everything said on the board, and in the chat channels it is copied to, lands here.'))
        : thread?.missing ? empty('That conversation is gone', h('a', { href: '#/talk' }, 'Back to the list'))
          : !loaded ? h('p.boot', 'Loading…')
            : h('div.thread', { 'data-key': `th${thread.root.id}` },
              threadHead(app, thread.root),
              h('div.threadscroll', { tabindex: '0', 'aria-label': 'Messages' }, conversation(app, [thread.root, ...thread.replies], { headed: true })),
              replyForm(app, `reply:${thread.root.id}`, { re: thread.root.id }))));
}

let shownThread = null, shownCount = 0;
export function after(app) {
  const t = app.data?.thread;
  if (!t?.root || !shownId(app)) { shownThread = null; return; }
  stick($('.threadscroll'), t.root.id);
  const count = t.replies.length;
  if (shownThread === t.root.id && count > shownCount) {
    const last = t.replies.at(-1);
    document.getElementById(`m${last.id}`)?.classList.add('fresh');
    document.getElementById('announce').textContent = `New message from ${senderName(last.from)}: ${last.subject || last.body}`;
  }
  shownThread = t.root.id;
  shownCount = count;
  markRead(app, [t.root, ...t.replies]);
}
export function leave() { shownThread = picked = null; }
