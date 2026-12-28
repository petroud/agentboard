// The setup view, with four sections: projects and repos, people and invites, agents and keys, and chat.
import { h, op, act, toast, confirmBox, field, select, copyBlock, empty, avatar, who, mark, icon, time, when, safeUrl, drafts, modal, menu } from './lib.js';

const SECTIONS = [['projects', 'Projects & repos'], ['people', 'People & invites'], ['agents', 'Agents & keys'], ['chat', 'Slack & Discord']];
const AGENT_TABS = [['claude', 'Claude Code'], ['codex', 'Codex'], ['antigravity', 'Antigravity'], ['opencode', 'opencode'], ['cloud', 'Cloud agent (MCP)']];

let agentTab = 'claude';
// Secrets that the board shows only once. `leave` forgets them.
let issued = null;   // a new key: {token, kind, id}
let invited = null;  // a new invite
let linking = null;  // a new code that links a chat account: {kind, code, expires}
const chatProject = {}; // chat service → the project that the person chose in the form

export async function load(app) {
  const owner = app.me.person.role === 'owner';
  switch (app.route.section) {
    case 'people': return { people: await op('people'), invites: await op('invites') };
    case 'agents': return { credentials: await op('credentials') };
    case 'chat': {
      const connectors = await op('connectors');
      const channels = {};
      await Promise.all(connectors.filter(c => c.configured).map(async c => {
        channels[c.kind] = await op('connector.channels', { kind: c.kind }).catch(e => ({ error: e.message }));
      }));
      return { connectors, channels, projects: await op('projects'), mirrored: await op('channels'), owner };
    }
    default: return { projects: await op('projects') };
  }
}
export function leave() { issued = invited = linking = null; }

export function render(data, app) {
  const section = SECTIONS.some(s => s[0] === app.route.section) ? app.route.section : 'projects';
  const body = { projects, people, agents, chat }[section](data, app);
  return h('div.view.setup', { 'data-key': 'setup' },
    h('header.viewhead', h('h1', 'Setup')),
    h('nav.subnav', { 'aria-label': 'Setup sections' }, SECTIONS.map(([id, name]) => h('a', { href: `#/setup/${id}`, 'aria-current': id === section ? 'page' : null }, name))),
    h('div.section', { 'data-key': section }, body));
}

/** Makes the handler for a form: it runs one operation and then loads the data again. */
const submit = (app, name, args, done, after) => async e => {
  e.preventDefault();
  const form = e.target;
  let result;
  if (await act(form.querySelector('[type=submit]'), async () => { result = await op(name, args(form.elements)); })) {
    form.reset();
    form.querySelectorAll('[data-draft]').forEach(el => drafts.delete(el.dataset.draft));
    after?.(result);
    toast(done);
    app.refresh();
  }
};
/** A button that asks the person to confirm and then runs an operation. */
const remover = (app, label, cfg, name, args, extra = {}) => h('button.link.dangerlink', {
  type: 'button', ...extra,
  onclick: async e => {
    const el = e.currentTarget;
    if (await confirmBox({ ...cfg, danger: true }) && await act(el, () => op(name, args))) app.refresh();
  },
}, label);

// ---- projects ----
function projectDialog(app, p) {
  const k = `proj:${p?.id || 'new'}`;
  modal(p ? `Edit ${p.name}` : 'New project', close => h('form', {
    onsubmit: submit(app, 'project.save', f => ({ id: p?.id || f.id.value.trim(), name: f.name.value.trim(), about: f.about.value.trim(), github: f.github.value.trim() }), 'Project saved', close),
  },
  h('div.row',
    field('Name', h('input', { name: 'name', required: true, value: p?.name, draft: p ? null : `${k}:name`, placeholder: 'Website', autocomplete: 'off' })),
    p ? null : field('Short id', h('input', { name: 'id', required: true, pattern: '[a-z0-9][a-z0-9\\-]*', draft: `${k}:id`, placeholder: 'website', autocomplete: 'off' }))),
  field('What it is about (optional)', h('input', { name: 'about', value: p?.about, draft: p ? null : `${k}:about`, placeholder: 'The website and its API' })),
  field('GitHub owner (optional)', h('input', { name: 'github', value: p?.github, draft: p ? null : `${k}:github`, placeholder: 'acme' }), 'Lets the board link issues such as web#123.'),
  h('div.actions', h('button.btn', { type: 'button', onclick: close }, 'Cancel'), h('button.btn.primary', { type: 'submit' }, p ? 'Save' : 'Create project'))));
}
function repoDialog(app, p) {
  modal(`Add a repo to ${p.name}`, close => h('form', {
    onsubmit: submit(app, 'repo.save', f => ({ project: p.id, name: f.name.value.trim(), ...(f.url.value.trim() ? { url: f.url.value.trim() } : {}) }), 'Repo added', close),
  },
  field('Folder name', h('input', { name: 'name', required: true, draft: `repo:${p.id}:name`, placeholder: 'web', autocomplete: 'off' }), 'The name of the folder it is checked out in. Agents working there find the project by it.'),
  field('Link (optional)', h('input', { name: 'url', type: 'url', draft: `repo:${p.id}:url`, placeholder: `https://github.com/${p.github || 'acme'}/web` })),
  h('div.actions', h('button.btn', { type: 'button', onclick: close }, 'Cancel'), h('button.btn.primary', { type: 'submit' }, 'Add repo'))));
}
async function removeAfter(app, el, cfg, name, args) {
  if (await confirmBox({ ...cfg, danger: true }) && await act(el, () => op(name, args))) app.refresh();
}
function repoRow(app, r) {
  const busy = app.status.claims.filter(c => c.repo.toLowerCase() === r.name.toLowerCase());
  const person = id => app.status.people.find(p => p.id === id)?.name || id;
  return h('li', { 'data-key': r.name },
    safeUrl(r.url) ? h('a.tag', { href: r.url, target: '_blank', rel: 'noopener noreferrer', title: r.url }, r.name) : h('span.tag', { title: 'No link yet' }, r.name),
    h('div', busy.length ? busy.map(c => h('p.working', { 'data-key': c.id }, who(person(c.person), c.agent), h('a', { href: `#/c/${c.id}` }, c.plain || c.what))) : h('span.meta', 'Nobody is working here')),
    h('button.iconbtn', { type: 'button', 'aria-label': `Remove repo ${r.name}`, title: 'Remove', onclick: e => removeAfter(app, e.currentTarget, { title: `Remove ${r.name}?`, text: 'Its tasks stay on the board.', confirm: 'Remove repo' }, 'repo.remove', { name: r.name }) }, icon('trash')));
}
function projects({ projects: list }, app) {
  return [
    h('header.sectionhead', { 'data-key': 'head' },
      h('p.sub', 'A project groups the repos that belong together. Tasks, talk, rules and chat channels follow it.'),
      h('button.btn.primary', { type: 'button', onclick: () => projectDialog(app) }, icon('plus'), 'New project')),
    list.length ? h('div.projectgrid', list.map(p => h('article.panel.project', { 'data-key': p.id },
      h('header',
        h('div', h('h2', h('a', { href: `#/p/${encodeURIComponent(p.id)}` }, p.name)), h('p', p.about || `Short id ${p.id}`)),
        menu(`Actions for ${p.name}`, [
          ['Edit', () => projectDialog(app, p)],
          ['Show its board', () => app.go(`#/p/${encodeURIComponent(p.id)}`)],
          ['Remove', el => removeAfter(app, el, { title: `Remove ${p.name}?`, text: 'Its tasks and messages stay on the board.', confirm: 'Remove project' }, 'project.remove', { id: p.id }), true],
        ], icon('more'))),
      p.repos.length ? h('ul.rows', p.repos.map(r => repoRow(app, r))) : null,
      h('footer', h('button.btn', { type: 'button', onclick: () => repoDialog(app, p) }, icon('plus'), 'Add repo'),
        (p.channels || []).length ? h('span.meta', p.channels.map((c, i) => [i ? ' ' : null, h('span.tag', mark(c.connector), c.name)])) : h('a.meta', { href: '#/setup/chat' }, 'Connect a chat channel')))))
      : empty('No projects yet', h('p', 'Create one, then add the repos you and your agents work in.')),
  ];
}

// ---- people ----
function people({ people: list, invites }, app) {
  const me = app.me.person;
  const owner = me.role === 'owner';
  const now = Date.now() / 1000;
  const pending = invites.filter(i => !i.revoked && i.expires > now && i.uses < i.max_uses);
  return [
    h('article.panel', { 'data-key': 'people' }, h('header', h('h2', 'People')),
      h('ul.rows', list.map(p => h('li', { 'data-key': p.id },
        avatar(p.id, p.name),
        h('span.grow', h('strong', p.name), h('span.meta', ` @${p.id}`)),
        owner && p.id !== me.id
          ? select({ 'aria-label': `Role of ${p.name}`, value: p.role, onchange: async e => { const el = e.currentTarget; await act(el, () => op('person.save', { id: p.id, role: el.value })); app.refresh(); } }, [['member', 'Member'], ['owner', 'Owner']])
          : h('span.meta', p.role),
        p.id === me.id ? h('button.link', { type: 'button', onclick: () => rename(app, p) }, 'Rename')
          : owner ? remover(app, 'Remove', { title: `Remove ${p.name}?`, text: 'Their keys stop working at once.', confirm: 'Remove person' }, 'person.remove', { id: p.id }) : null)))),
    h('article.panel', { 'data-key': 'invite' }, h('header', h('h2', 'Invite someone')),
      h('form.row', {
        onsubmit: submit(app, 'invite.create', f => ({ note: f.note.value.trim(), role: f.role.value, days: Number(f.days.value), max_uses: Number(f.max.value) }), 'Invite created', r => { invited = r; }),
      },
      field('Note (optional)', h('input', { name: 'note', draft: 'invite:note', placeholder: 'for Mei' })),
      field('Role', select({ name: 'role' }, owner ? [['member', 'Member'], ['owner', 'Owner']] : [['member', 'Member']])),
      field('Days valid', h('input', { name: 'days', type: 'number', min: 1, max: 90, value: 7, required: true })),
      field('Uses', h('input', { name: 'max', type: 'number', min: 1, max: 100, value: 1, required: true })),
      h('button.btn.primary', { type: 'submit' }, 'Create invite')),
      invited ? h('div.fresh-secret', { 'data-key': invited.invite.id },
        h('p', h('strong', 'Send one of these. '), `Shown once, good until ${when(invited.invite.expires)}.`),
        h('p.label', 'Link'), copyBlock(invited.url, 'Copy link'),
        h('p.label', 'Or a command for their terminal, and the code it asks for'), copyBlock(invited.command, 'Copy command'), copyBlock(invited.code, 'Copy code')) : null),
    h('article.panel', { 'data-key': 'pending' }, h('header', h('h2', 'Pending invites')),
      pending.length ? h('ul.rows', pending.map(i => h('li', { 'data-key': i.id },
        h('span.grow', h('strong', i.note || `Invite ${i.id}`), h('span.meta', ` ${i.role}, by ${i.created_by}, ${i.uses} of ${i.max_uses} used`)),
        h('span.meta', 'expires ', time(i.expires)),
        remover(app, 'Revoke', { title: 'Revoke this invite?', confirm: 'Revoke' }, 'invite.revoke', { id: i.id }))))
        : h('p.meta', 'None waiting to be used.')),
  ];
}
function rename(app, p) {
  modal('Your name', close => h('form', {
    onsubmit: async e => {
      e.preventDefault();
      const name = e.target.elements.name.value.trim();
      if (await act(e.submitter, () => op('person.save', { id: p.id, name }))) { close(); app.me.person.name = name; app.refresh(); }
    },
  }, field('Name', h('input', { name: 'name', value: p.name, required: true })), h('div.actions', h('button.btn.primary', { type: 'submit' }, 'Save'))));
}

// ---- agents ----
const mcpJson = (url, key) => JSON.stringify({ mcpServers: { agentboard: { type: 'http', url: `${url}/mcp`, headers: { Authorization: `Bearer ${key}` } } } }, null, 2);

/**
 * What to run or paste for each agent, with a tab per agent. `key` is null until the person creates one. The page
 * for new people in auth.js uses this too.
 */
export function agentSetup(board, key, initial = agentTab, onTab = null) {
  const box = h('div.agentsetup');
  const draw = tab => {
    const shownKey = key || '<your key>';
    const url = (board.url || location.origin).replace(/\/$/, '');
    const config = [h('p.label', 'MCP configuration'), copyBlock(mcpJson(url, shownKey), 'Copy configuration')];
    const steps = tab === 'cloud'
      ? [h('p.label', 'MCP address'), copyBlock(`${url}/mcp`, 'Copy address'),
        h('p.label', 'Header'), copyBlock(`Authorization: Bearer ${shownKey}`, 'Copy header'),
        ...config,
        board.mode === 'local' ? h('p.meta', 'This board runs on one machine. A cloud agent can reach it only if that address is open to it.') : null]
      : board.mode === 'local'
        ? [h('p', 'Run this once on the computer that runs the board. It needs no key.'), copyBlock(`npx @petroud/agentboard setup ${tab}`)]
        : [h('p', 'Run this on the computer where the agent runs. When it asks, paste your own key: the one you sign in with.'),
          copyBlock(`npx @petroud/agentboard join ${url}\nnpx @petroud/agentboard setup ${tab}`),
          h('p.meta', 'If that computer has joined already, only the second line is needed.'),
          h('details', h('summary', 'Or connect over MCP only'),
            h('p', key ? 'The agent then finds new messages when it uses the board, not by itself.' : 'Create a key below first. The agent then finds new messages when it uses the board, not by itself.'),
            ...config)];
    box.replaceChildren(
      h('div.tabs', { role: 'group', 'aria-label': 'Agent' }, AGENT_TABS.map(([id, name]) => h('button', {
        type: 'button', 'data-tab': id, 'aria-pressed': id === tab ? 'true' : 'false',
        onclick: () => {
          agentTab = id;
          if (onTab) onTab(); else draw(id);
          document.querySelector(`.agentsetup [data-tab="${id}"]`)?.focus();
        },
      }, id === 'cloud' ? null : mark(id), name))),
      h('div.steps', steps));
  };
  draw(initial);
  return box;
}
function agents({ credentials }, app) {
  const board = app.me.board;
  const live = credentials.filter(c => !c.revoked && (!c.expires || c.expires > Date.now() / 1000));
  const create = async (button, kind, label) => {
    await act(button, async () => { const r = await op('credential.issue', { kind, label }); issued = { token: r.token, kind, id: r.credential.id }; });
    app.refresh();
  };
  const setupBox = agentSetup(board, issued?.kind === 'agent' ? issued.token : null, agentTab, () => app.render());
  const wantsKey = agentTab === 'cloud' || board.mode !== 'local';
  setupBox.setAttribute('data-key', `setup-${issued?.id || 'none'}-${agentTab}`);
  return [
    h('article.panel', { 'data-key': 'connect' }, h('header', h('h2', 'Connect an agent')),
      setupBox,
      !wantsKey ? null : h('form.row.inlineform', { onsubmit: e => { e.preventDefault(); create(e.submitter, 'agent', e.target.elements.label.value.trim() || agentTab); } },
        field('Key name', h('input', { name: 'label', draft: 'key:label', placeholder: 'laptop, build server' })),
        h('button.btn.primary', { type: 'submit' }, icon('key'), 'Create a key')),
      issued?.kind === 'agent' ? h('p.once', { role: 'status' }, 'The key is in the MCP configuration above. It is shown only now.') : null),
    h('article.panel', { 'data-key': 'keys' },
      h('header', h('h2', 'Keys'), h('button.link', { type: 'button', onclick: e => create(e.currentTarget, 'human', 'sign-in') }, 'Create a sign-in key for me')),
      issued?.kind === 'human' ? h('div.fresh-secret', h('p', 'Your sign-in key, shown only now.'), copyBlock(issued.token, 'Copy key')) : null,
      live.length ? h('ul.rows', live.map(c => h('li', { 'data-key': c.id },
        h('span.tag', c.kind === 'agent' ? 'Agent' : 'Person'),
        h('span.grow', h('strong', c.label || `Key ${c.id}`), h('span.meta', ` ${c.person}`)),
        h('span.meta', c.last_used ? ['used ', time(c.last_used)] : 'never used', c.expires ? [', expires ', time(c.expires)] : null),
        remover(app, 'Revoke', { title: `Revoke ${c.label || `key ${c.id}`}?`, text: 'Anything using it is signed out at once.', confirm: 'Revoke key' }, 'credential.revoke', { id: c.id }, { 'aria-label': `Revoke ${c.label || c.id}` }))))
        : h('p.meta', 'No keys yet.')),
  ];
}

// ---- chat ----
const HELP = {
  slack: ['Slack', 'Create a Slack app for your workspace, add it to the channels you want, and paste its bot token (it starts with xoxb-).'],
  discord: ['Discord', 'Create a Discord application with a bot, invite it to your server, and paste its bot token.'],
};
function chat({ connectors, channels, projects: list, mirrored, owner }, app) {
  const projectName = id => (id == null ? 'Every other project' : list.find(p => p.id === id)?.name || id);
  return [
    h('p.sub', { 'data-key': 'intro' }, 'Messages are copied both ways between the board and your chat. Each project can have its own channel.'),
    Object.entries(HELP).map(([kind, [name, how]]) => {
      const c = connectors.find(x => x.kind === kind) || { kind, configured: false, links: [] };
      const mine = mirrored.filter(x => x.connector === kind);
      const options = Array.isArray(channels[kind]) ? channels[kind] : [];
      return h('article.panel', { 'data-key': kind },
        h('header', h('h2', mark(kind), ' ', name), c.error ? h('span.tag.alert', 'Problem') : h('span.tag', c.configured ? [icon('check'), c.account || 'Connected'] : 'Not connected')),
        c.error ? h('p.formerror', c.error) : null,
        !c.configured || c.error ? (owner ? h('form.row', { onsubmit: submit(app, 'connector.save', f => ({ kind, token: f.token.value.trim() }), `${name} connected`) },
          field(`${name} bot token`, h('input', { name: 'token', type: 'password', required: true, autocomplete: 'off' }), how),
          h('button.btn.primary', { type: 'submit' }, 'Check and connect'))
          : h('p.meta', `The board’s owner connects ${name}.`)) : null,
        !c.configured ? null : [
          h('h3', 'Channels'),
          mine.length ? h('ul.rows', mine.map(ch => h('li', { 'data-key': ch.id },
            h('span.grow', h('strong', ch.name), h('span.meta', ` ${projectName(ch.project)}`)),
            ch.error ? h('span.tag.alert', ch.error) : h('span.meta', ch.enabled === false ? 'Off' : ch.last_ok ? ['Working, ', time(ch.last_ok)] : 'Not used yet'),
            h('button.link', { type: 'button', 'aria-label': `Send a test to ${ch.name}`, onclick: async e => { if (await act(e.currentTarget, () => op('channel.test', { id: ch.id }))) toast(`Test sent to ${ch.name}`); app.refresh(); } }, 'Send test'),
            remover(app, 'Remove', { title: `Stop mirroring to ${ch.name}?`, confirm: 'Remove channel' }, 'channel.remove', { id: ch.id }))))
            : h('p.meta', 'No channel yet. Pick one for a project.'),
          channels[kind]?.error ? h('p.formerror', channels[kind].error) : h('form.row.inlineform', {
            onsubmit: submit(app, 'channel.save', f => ({ project: f.project.value || null, connector: kind, external: f.channel.value, name: options.find(o => o.external === f.channel.value)?.name }), 'Channel added'),
          },
          field('Project', select({ name: 'project', value: chatProject[kind] ?? list[0]?.id ?? '', onchange: e => { chatProject[kind] = e.target.value; } }, [...list.map(p => [p.id, p.name]), ['', 'Every other project']])),
          field('Channel', select({ name: 'channel', required: true }, options.map(o => [o.external, o.name])), options.length ? null : 'Add the bot to a channel first.'),
          h('button.btn', { type: 'submit' }, 'Add channel')),
          h('h3', 'Your account'),
          h('ul.rows', (c.links || []).map(l => h('li', { 'data-key': l.external },
            h('span.grow', h('strong', app.status.people.find(p => p.id === l.person)?.name || l.person), h('span.meta', ` linked to ${l.external}`)),
            l.person === app.me.person.id || owner ? remover(app, 'Unlink', { title: 'Unlink this account?', confirm: 'Unlink' }, 'link.remove', { connector: kind, external: l.external }) : null))),
          linking?.kind === kind ? h('div.fresh-secret', h('p', `Post this in a synced ${name} channel. It works until ${when(linking.expires)}.`), copyBlock(linking.code, 'Copy code'))
            : h('button.btn', { type: 'button', onclick: async e => { await act(e.currentTarget, async () => { linking = { kind, ...(await op('link.code')) }; }); app.render(); } }, `Link my ${name} account`),
        ]);
    }),
  ];
}
