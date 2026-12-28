// The activity view: what happened on the board, by day.
import { h, op, avatar, nameOf, agentName, clock, day, empty, select } from './lib.js';
import { matches, filterBox } from './talk.js';

const PAGE = 80;
let pages = 1;
export async function load(app) {
  const args = app.project ? { project: app.project, limit: PAGE } : { limit: PAGE };
  const events = [];
  let more = false;
  for (let i = 0; i < pages; i++) {
    const page = await op('activity', i ? { ...args, before: events.at(-1).id } : args);
    events.push(...page);
    more = page.length === PAGE;
    if (!more) break;
  }
  return { events, more };
}
// Leave these out. An answer is also a message of its own, and each message shows who read it.
const SKIP = new Set(['message.answered', 'message.read']);
const CLAIM = { started: 'claimed', progress: 'on', done: 'finished', released: 'let go of', takeover: 'took over', reviewed: 'reviewed' };
const CHANGED = { rule: 'rule', project: 'project', channel: 'chat channel', credential: 'key', invite: 'invite', sync: 'chat copy' };

/** Joins changes of the same kind that one person made shortly after each other. */
function gather(events) {
  const out = [];
  for (const e of events) {
    const last = out.at(-1);
    if (e.kind.endsWith('.changed') && last?.kind === e.kind && last.person === e.person && last.project === e.project && last.ts - e.ts < 300) last.texts.push(e.text);
    else out.push({ ...e, texts: [e.text] });
  }
  return out;
}

/** The sentence about an event, without the name at its start. */
function told(app, e) {
  const [family, verb] = e.kind.split('.');
  if (family === 'claim') {
    const at = e.text.indexOf(': ');
    const key = at < 0 ? e.text : e.text.slice(0, at);
    const rest = at < 0 ? '' : e.text.slice(at + 2).replace(/^Reviewed, /, '');
    return [`${CLAIM[verb] || verb} `, h('a.tag', { href: `#/c/${e.claim}` }, key), rest ? [' ', h('q', rest)] : null];
  }
  if (family === 'message') {
    const to = e.text.match(/^to ([a-z0-9-]+): ([^]*)$/);
    const name = to && app.status.people.find(p => p.id === to[1]);
    return [name ? `wrote to ${name.id === app.me.person.id ? 'you' : name.name} ` : 'wrote ', h('a', { href: `#/talk/${e.message}` }, name ? to[2] : e.text)];
  }
  if (family === 'session') return verb === 'started' ? `started work${e.text ? ` in ${e.text}` : ''}` : 'stopped';
  if (e.kind === 'person.joined') return e.text || 'joined';
  if (e.kind === 'person.away') return `is away${e.text ? `: ${e.text}` : ''}`;
  if (e.kind === 'person.back') return 'is back';
  const n = e.texts.length;
  return [`changed ${n > 1 ? `${n} ${CHANGED[family] || family}s` : `a ${CHANGED[family] || family}`}`, e.texts.some(Boolean) ? [': ', h('q', [...e.texts].reverse().filter(Boolean).join(', '))] : null];
}

export function render({ events, more }, app) {
  const name = id => app.status.people.find(p => p.id === id)?.name || id || 'The board';
  const project = id => app.status.projects.find(p => p.id === id)?.name;
  // The board returns pages in the order of the ids. Sort by time, so that each day is one group.
  const shown = gather([...events].filter(e => !SKIP.has(e.kind)).sort((a, b) => b.ts - a.ts || b.id - a.id))
    .filter(e => matches(app, ...e.texts, name(e.person), e.agent && agentName(e.agent), project(e.project)));
  const days = [];
  for (const e of shown) {
    const d = day(e.ts);
    if (days.at(-1)?.[0] !== d) days.push([d, []]);
    days.at(-1)[1].push(e);
  }
  return h('div.view.activity', { 'data-key': 'activity' },
    h('header.viewhead', h('h1', 'Activity'),
      filterBox(app, 'Filter activity'),
      h('label.inline', h('span.sr', 'Project'), select({ value: app.project || '', onchange: e => app.setProject(e.target.value) },
        [['', 'Every project'], ...app.status.projects.map(p => [p.id, p.name])]))),
    days.length ? days.map(([d, list]) => h('section.day', { 'data-key': d }, h('h2', d), h('ol', list.map(e => {
      const agent = e.actor === 'agent' ? e.agent || 'mcp' : null;
      return h('li', { 'data-key': `e${e.id}` },
        h('time', { datetime: new Date(e.ts * 1000).toISOString() }, clock(e.ts)),
        avatar(e.person || 'board', name(e.person), agent),
        h('p', nameOf(e.actor === 'system' ? 'The board' : name(e.person), agent), ' ', told(app, e)),
        h('span.meta', app.project ? null : project(e.project)));
    })))) : empty(app.query ? 'Nothing matches' : 'Nothing has happened yet', h('p', app.query ? 'Try fewer words.' : 'Claims, messages and reviews show up here as they happen.')),
    more ? h('button.btn', { type: 'button', onclick: () => { pages++; app.refresh(); } }, 'Show older') : null);
}
