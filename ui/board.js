// The board view: messages that wait for you, the active claims, the finished ones, and one opened claim.
//
// The UI draws a claim as a paper ticket, so the code and the CSS call it a ticket.
import { $, h, op, icon, markdown, avatar, who, agentName, span, time, ext, safeUrl, act, fail, toast, modal, confirmBox, field, select, drafts, empty, copyBlock, menu, wide, stick, ApiError } from './lib.js';
import { face, sender, senderName, replyForm, options, conversation, markRead, matches, filterBox, taskTag } from './talk.js';

const enc = encodeURIComponent;
const boardHash = app => (app.project ? `#/p/${enc(app.project)}` : '#/');
export function closeDrawer(app) { app.go(boardHash(app)); }

export async function load(app) {
  const scope = app.project ? { project: app.project } : {};
  const closed = await op('claims', { ...scope, status: 'closed', limit: 8 });
  let open = null, messages = [];
  const id = app.route.claim;
  if (id) {
    open = app.status.claims.find(c => c.id === id) || closed.find(c => c.id === id)
      || (await op('claims', { status: 'all', limit: 500 })).find(c => c.id === id) || { missing: true, id };
    // A question about a task has a thread of its own. Show all threads of the task as one conversation.
    if (!open.missing) {
      const roots = await op('messages', { claim: id, limit: 20 });
      const threads = await Promise.all(roots.map(m => op('thread', { id: m.id })));
      messages = threads.flatMap(t => [t.root, ...t.replies]).sort((x, y) => x.ts - y.ts || x.id - y.id);
    }
  }
  return { closed, open, messages, finished: new Set(closed.filter(c => c.status === 'done').map(c => c.id)) };
}

// ---- tickets ----
// Claim → when this page first showed it. For its first 900 ms a ticket is `fresh`, and app.css animates it.
const firstSeen = new Map();
const fresh = id => {
  if (!firstSeen.has(id)) firstSeen.set(id, Date.now());
  return Date.now() - firstSeen.get(id) < 900;
};
const personOf = (app, id) => app.status.people.find(p => p.id === id)?.name || id;

/** The latest verdict of each reviewer. */
function reviews(app, c) {
  const latest = new Map();
  for (const r of c.reviews || []) latest.set(`${r.kind}:${r.person}:${r.actor}`, r);
  return [...latest.values()].map(r => {
    const good = r.verdict === 'approve';
    const word = good ? (r.kind === 'approval' ? 'Approved' : 'Reviewed') : (r.verdict === 'reject' ? 'Rejected' : 'Changes asked');
    const by = r.actor === 'agent' ? `${personOf(app, r.person)}’s agent` : personOf(app, r.person);
    return h(`span.tag${good ? '' : '.alert'}`, { 'data-key': `r${r.kind}${r.person}${r.actor}`, title: `${word} by ${by}${r.note ? `: ${r.note}` : ''}` }, icon(good ? 'check' : 'alert'), word, h('span.sr', ` by ${by}`));
  });
}
const quiet = c => (c.stale ? h('span.tag.waiting', `Gone quiet ${span(c.updated)}`) : null);

function ticket(app, c) {
  const name = personOf(app, c.person);
  return h(`article.ticket${c.stale ? '.stale' : ''}${app.data?.open?.id === c.id ? '.sel' : ''}${fresh(c.id) ? '.enter' : ''}`, { 'data-key': `claim-${c.id}`, 'data-claim': c.id },
    h('div.stub', avatar(c.person, name, c.agent)),
    h('div.tbody',
      h('h3', h('a.cover', { href: `#/c/${c.id}` }, c.plain || c.what)),
      c.note || c.plain ? h('p.what', c.note || c.what) : null),
    h('div.tside',
      h('div', quiet(c), reviews(app, c), h('span.tag', c.key)),
      h('span', { title: 'Time since the claim' }, name, c.agent ? h('span.sr', `’s ${agentName(c.agent)}`) : ' in person', `, ${span(c.started)}`)));
}

function finishedRow(app, c) {
  return h('li.torn', { 'data-key': `done-${c.id}` },
    h('a', { href: `#/c/${c.id}` },
      avatar(c.person, personOf(app, c.person), c.agent),
      h('span.torn-text', c.summary || c.plain || c.what),
      h('span.tag', c.key),
      h('span.meta', c.status === 'done' ? null : 'let go, ', time(c.finished || c.updated))));
}

// ---- needs you ----
function needs(app, m) {
  return h(`li.need.type-${m.type}`, { 'data-key': `need-${m.id}` },
    h('div.need-text',
      face(m.from),
      h('p.subject', h('a', { href: `#/talk/${m.thread || m.id}` }, m.subject || m.body)),
      m.body && m.body !== m.subject ? h('div.need-body', markdown(m.body)) : null,
      h('div.need-foot', m.type === 'alert' ? h('span.tag.alert', 'Urgent') : null, h('span', sender(m.from), m.type === 'request' ? ' asks you to do this' : ' asks you'), time(m.ts), m.claim ? taskTag(m.claim) : null)),
    m.options?.length ? options(app, m) : replyForm(app, `need:${m.id}`, { re: m.id }, `Reply to ${senderName(m.from)}`, 1));
}

function welcome(app) {
  return h('div.welcome', { 'data-key': 'welcome' },
    h('h2', 'Nothing is claimed yet.'),
    h('p', 'Agent Board is a shared board for you, your colleagues and your coding agents. Whoever takes a task claims it first, so no two of you do the same work. Questions, answers and reviews stay attached to it.'),
    h('ol',
      h('li', h('p', 'Connect your agent. Swap claude for codex, antigravity or opencode.'), copyBlock(`${app.me.board.mode === 'hub' ? `npx @petroud/agentboard join ${location.origin}\n` : ''}npx @petroud/agentboard setup claude`)),
      h('li', h('p', 'Claim a first task, from a terminal or with the button above.'), copyBlock('npx @petroud/agentboard claim web/fix-login "Fix the login timeout"'))),
    h('p', 'Then ', h('a', { href: '#/setup/projects' }, 'register your repos'), ', ', h('a', { href: '#/setup/people' }, 'invite people'), ' and ', h('a', { href: '#/rules' }, 'agree on how you work'), '.'));
}

export function render(data, app) {
  const project = app.status.projects.find(p => p.id === app.project);
  const inScope = x => !app.project || x.project === app.project || x.project == null;
  const active = app.status.claims.filter(c => (!app.project || c.project === app.project) && matches(app, c.key, c.plain, c.what, c.note, c.person, c.agent));
  const waiting = (app.status.waiting || []).filter(inScope);
  const closed = data.closed.filter(c => matches(app, c.key, c.plain, c.what, c.summary, c.person));
  const blank = !app.status.claims.length && !data.closed.length && !waiting.length && !app.project;

  let groups;
  if (app.project) groups = [[null, active]];
  else {
    const by = new Map(app.status.projects.map(p => [p.id, [p, []]]));
    for (const c of active) {
      if (!by.has(c.project)) by.set(c.project, [{ id: null, name: c.project || 'No project' }, []]);
      by.get(c.project)[1].push(c);
    }
    groups = [...by.values()].filter(g => g[1].length);
  }
  const n = app.status.claims.length;
  // On a narrow screen the opened ticket covers the board, so the keyboard must stay in the ticket. On a wide
  // screen both are next to each other, and the keyboard reaches both.
  const covered = !!data.open && !wide.matches;

  return h(`div.view.board${data.open ? '.has-open' : ''}`, { 'data-key': 'board' },
    h('div.boardmain', { 'data-key': 'main', inert: covered },
      h('header.viewhead',
        h('div', h('h1', project ? project.name : 'Everything'),
          h('p.sub', project ? project.about : blank ? 'A new board, ready for its first task.' : `${n} ${n === 1 ? 'task' : 'tasks'} claimed in ${app.status.projects.length} ${app.status.projects.length === 1 ? 'project' : 'projects'}`),
          project ? h('div.repolinks', project.repos.map(r => (safeUrl(r.url) ? h('a.tag', { href: r.url, target: '_blank', rel: 'noopener noreferrer' }, r.name) : h('span.tag', r.name))),
            project.repos.length ? null : h('a', { href: '#/setup/projects' }, 'Add its first repo')) : null),
        h('div.actions',
          n > 4 || app.query ? filterBox(app, 'Filter tasks') : null,
          h('button.btn.primary', { type: 'button', title: 'Keyboard: c', onclick: () => claimTask(app) }, icon('plus'), 'Claim a task'))),
      waiting.length ? h('section.needs', { 'data-key': 'needs', 'aria-label': 'Waiting for you' },
        h('ul', { 'aria-live': 'polite' }, waiting.map(m => needs(app, m)))) : null,
      blank ? welcome(app) : h('div.tickets-area', { 'data-key': 'tickets' },
        !active.length ? empty(app.query ? 'No task matches' : 'Nothing claimed', h('p', app.query ? 'Try fewer words.' : 'Nobody is working here right now. Claim a task before you start it.'))
          : groups.map(([p, list]) => h('section.group', { 'data-key': `g-${p?.id}` },
            p ? h('h2', p.id ? h('a', { href: `#/p/${enc(p.id)}` }, p.name) : p.name, p.about ? h('small', p.about) : null) : h('h2.sr', 'Claimed tasks'),
            h('div.tickets', list.map(c => ticket(app, c))))),
        closed.length ? h('section.finished', { 'data-key': 'finished' }, h('h2', 'Finished lately'), h('ul', closed.map(c => finishedRow(app, c)))) : null)),
    data.open ? drawer(app, data) : null);
}

// ---- one ticket, opened ----
async function change(app, el, name, args, done) {
  if (await act(el, async () => { const r = await op(name, args); (r.warnings || []).forEach(w => toast(w, 'warn')); })) {
    toast(done);
    await app.refresh();
  }
}

function actions(app, c) {
  const me = app.me.person;
  const mine = c.person === me.id;
  const at = { repo: c.repo, task: c.task };
  const button = (label, kind, fn) => h(`button.btn${kind}`, { type: 'button', onclick: e => fn(e.currentTarget) }, label);
  const ask = async (el, cfg, name, key, extra, done) => {
    const text = await confirmBox(cfg);
    if (text === null) return;
    change(app, el, name, { ...at, ...extra, ...(typeof text === 'string' && text ? { [key]: text } : {}) }, done);
  };
  const review = (verdict, cfg, done) => el => ask(el, { title: `${cfg.title} ${c.key}`, input: cfg.input, confirm: cfg.confirm, danger: cfg.danger }, cfg.op, 'note', { verdict }, done);
  const approve = review('approve', { op: 'approve', title: 'Approve', input: 'Note (optional)', confirm: 'Approve' }, 'Approved');
  const finish = el => ask(el, { title: `Finish ${c.key}`, input: 'What changed (optional)', confirm: 'Mark done' }, 'done', 'summary', {}, 'Done');
  const more = [
    mine ? null : ['Approve', approve],
    ['Reject', review('reject', { op: 'approve', title: 'Reject', input: 'Why', confirm: 'Reject', danger: true }, 'Rejected')],
    mine || me.role === 'owner' ? ['Release', el => ask(el, {
      title: `Release ${c.key}`, text: mine ? 'The task goes back and someone else can take it.' : `This takes the task away from ${personOf(app, c.person)}.`,
      input: 'Why (optional)', confirm: 'Release', danger: !mine,
    }, 'release', 'reason', mine ? {} : { force: true }, 'Released'), true] : null,
  ];
  // An agent marks its own task as done. So this button stands out only when you hold the claim yourself.
  return h('div.ticket-actions',
    mine ? [button('Mark done', c.agent ? '' : '.primary', finish), button('Approve', '', approve)]
      : [button('Looks good', '.primary', review('approve', { op: 'review', title: 'Review', input: 'Note (optional)', confirm: 'Record review' }, 'Review recorded')),
        button('Ask for changes', '', review('changes', { op: 'review', title: 'Changes for', input: 'What needs to change', confirm: 'Ask for changes' }, 'Changes asked for'))],
    menu('More', more));
}

function drawer(app, data) {
  const c = data.open;
  const beside = wide.matches;
  const close = h('button.iconbtn', { type: 'button', 'aria-label': 'Close', onclick: () => closeDrawer(app) }, icon('close'));
  const shell = (...kids) => h('div.drawer-wrap', { 'data-key': `drawer-${c.id}` },
    h('div.scrim', { onclick: () => closeDrawer(app) }),
    h(`div.drawer${focused === null ? '.enter' : ''}`, { role: beside ? 'region' : 'dialog', 'aria-modal': beside ? null : 'true', 'aria-label': c.key || 'Task', tabindex: '-1' }, ...kids));
  if (c.missing) return shell(h('div.drawer-info', h('header', h('h2', 'That task is gone'), close)));
  const active = c.status === 'active';
  return shell(
    h('div.drawer-info',
      h('header', h('h2', c.plain || c.what), close),
      c.plain ? h('p.what', c.what) : null,
      h('div.facts',
        who(personOf(app, c.person), c.agent),
        h('span.tag', c.key),
        h('span', active ? span(c.started) : [c.status === 'done' ? 'finished ' : 'let go ', time(c.finished || c.updated)]),
        c.url ? ext(c.url, 'Open the issue') : null,
        quiet(c), reviews(app, c)),
      c.summary ? h('p.summary', c.summary) : null,
      active ? actions(app, c) : null),
    h('div.drawer-scroll', { tabindex: '0', 'aria-label': 'Conversation' },
      data.messages.length ? conversation(app, data.messages) : h('p.meta', 'Nothing said about this task yet.')),
    replyForm(app, `claim:${c.id}`, c.thread ? { re: c.thread } : { task: { repo: c.repo, task: c.task }, project: c.project }, 'Write about this task'));
}

let focused = null; // the opened ticket that has the focus
/** Moves the focus into a ticket when it opens, and back to its place on the board when it closes. */
export function after(app) {
  const id = app.data?.open?.id ?? null;
  if (id !== focused) {
    if (id) $('.drawer')?.focus({ preventScroll: true });
    else if (focused) $(`[data-claim="${focused}"] a.cover`)?.focus({ preventScroll: true });
    focused = id;
  }
  document.documentElement.classList.toggle('locked', !!id && !wide.matches);
  if (id && !app.data.open.missing) {
    stick($('.drawer-scroll'), id);
    markRead(app, app.data.messages);
  }
}
export function leave() { focused = null; document.documentElement.classList.remove('locked'); }

export function claimTask(app) {
  if ($('dialog[open]')) return;
  const projects = app.status.projects;
  const repos = projects.filter(p => !app.project || p.id === app.project).flatMap(p => p.repos.map(r => [r.name, `${r.name} (${p.name})`]));
  modal('Claim a task', close => {
    if (!repos.length) {
      return h('div', h('p', 'Register a repo first, so your claim has somewhere to live.'),
        h('div.actions', h('a.btn.primary', { href: '#/setup/projects', onclick: close }, 'Add a project and repo')));
    }
    const conflict = h('div.conflict', { role: 'alert' });
    const submit = async (form, takeover) => {
      const f = form.elements;
      const args = { repo: f.repo.value, task: f.task.value.trim(), what: f.what.value.trim() };
      if (f.plain.value.trim()) args.plain = f.plain.value.trim();
      if (takeover) args.takeover = true;
      conflict.replaceChildren();
      try {
        const r = await op('claim', args);
        (r.warnings || []).forEach(w => toast(w, 'warn'));
        ['task', 'what', 'plain'].forEach(k => drafts.delete(`agentboard:${k}`));
        close();
        toast(`Yours: ${args.repo} ${args.task}`);
        app.refresh();
      } catch (e) {
        if (e instanceof ApiError && e.code === 'taken') {
          const c = e.data;
          conflict.replaceChildren(h('p', h('strong', `${personOf(app, c.person)} already has ${c.key}`), c.agent ? ` with ${agentName(c.agent)}` : '', `: ${c.plain || c.what}`),
            h('button.btn.danger', { type: 'button', onclick: () => submit(form, true) }, 'Take it over'));
        } else fail(e);
      }
    };
    return h('form', { onsubmit: e => { e.preventDefault(); submit(e.target, false); } },
      h('div.row',
        field('Repo', select({ name: 'repo' }, repos)),
        field('Task', h('input', { name: 'task', required: true, draft: 'agentboard:task', placeholder: '#123 or fix-login', autocomplete: 'off' }))),
      field('What you are doing', h('input', { name: 'what', required: true, draft: 'agentboard:what', autocomplete: 'off' }), 'For agents and colleagues who know the code.'),
      field('In plain words (optional)', h('input', { name: 'plain', draft: 'agentboard:plain', autocomplete: 'off' }), 'What changes for people. This is the line everyone reads.'),
      conflict,
      h('div.actions', h('button.btn', { type: 'button', onclick: close }, 'Cancel'), h('button.btn.primary', { type: 'submit' }, 'Claim a task')));
  });
}
