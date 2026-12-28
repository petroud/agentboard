// The rules view: the house rules of the team. It shows each rule as one sentence, and the form edits that sentence.
import { h, op, act, toast, confirmBox, field, select, empty } from './lib.js';

const WHEN = [['always', 'At any time'], ['claim', 'Before a task is claimed'], ['progress', 'Before progress is posted'], ['done', 'Before a task is done'], ['release', 'Before a task is released'], ['takeover', 'Before a task is taken over']];
const NEEDS = [['', 'nothing, it is guidance'], ['summary', 'a summary'], ['link', 'a link to the work'], ['review', 'someone else’s review'], ['peer-review', 'another person’s review'], ['approval', 'a person’s approval'], ['max-claims', 'a limit on open claims']];
const LEVEL = [['block', 'Blocks'], ['warn', 'Warns'], ['guide', 'Tells']];
// Whether the board can check this need at this moment. `save` in src/core/rules.rs has the same conditions.
const fits = (on, need) => !need || (need === 'max-claims' ? on === 'claim'
  : on !== 'always' && !(on === 'claim' && ['review', 'peer-review', 'approval'].includes(need)));
const label = (list, v) => list.find(x => x[0] === (v ?? ''))?.[1] ?? v;

let editing = null; // the rule in the form, or null

export async function load(app) {
  const [rules, presets] = await Promise.all([op('rules', app.project ? { project: app.project } : {}), op('rule.presets')]);
  return { rules, presets };
}

const blank = app => ({ title: '', body: '', on: 'done', require: 'review', value: 3, level: 'warn', project: app.project, enabled: true });
const save = r => op('rule.save', {
  ...(r.id ? { id: r.id } : {}), title: r.title.trim(), body: r.body || '', on: r.on, require: r.require || null,
  value: r.require === 'max-claims' ? Number(r.value) || 1 : null, level: r.require ? r.level : 'guide', project: r.project || null, enabled: r.enabled,
});

function sentence(r) {
  if (!r.require) return h('p.sentence', 'Agents are told this ', h('b', label(WHEN, r.on).toLowerCase()));
  const needs = r.require === 'max-claims' ? [', a person may hold ', h('b', `at most ${r.value}`), ' open claims']
    : [' it needs ', h('b', label(NEEDS, r.require))];
  return h('p.sentence', label(WHEN, r.on), needs, ' ', h('span.tag', label(LEVEL, r.level)));
}

function form(app) {
  const r = editing;
  // When the two choices don't fit together, change the other one. See `fits`.
  const set = (key, parse = v => v) => e => {
    r[key] = parse(e.target.value);
    if (key === 'require' && r.require) {
      if (r.require === 'max-claims') r.on = 'claim';
      else if (!fits(r.on, r.require)) r.on = 'done';
      if (r.level === 'guide') r.level = 'warn';
    }
    if (key === 'on' && !fits(r.on, r.require)) r.require = null;
    app.render();
  };
  const type = key => e => { r[key] = e.target.value; };
  const pick = (key, list, text, parse) => select({ 'aria-label': text, value: r[key] ?? '', onchange: set(key, parse) }, list);
  return h('form.ruleform', {
    'data-key': `form-${r.id || 'new'}`,
    onsubmit: async e => {
      e.preventDefault();
      const button = e.target.querySelector('[type=submit]');
      if (await act(button, () => save(r))) { editing = null; toast('Rule saved'); app.refresh(); }
    },
  },
  h('h2', r.id ? 'Edit rule' : 'New rule'),
  h('div.sentence-edit',
    pick('on', WHEN, 'When'),
    h('span', r.require === 'max-claims' ? ', a person may hold at most' : ', it needs'),
    r.require === 'max-claims' ? h('input', { type: 'number', min: 1, max: 99, 'aria-label': 'Number of open claims', value: r.value ?? 3, oninput: type('value') }) : null,
    pick('require', NEEDS, 'Needs', v => v || null),
    h('span', ', and the board'),
    r.require ? pick('level', [['block', 'blocks'], ['warn', 'warns']], 'What happens') : h('b', 'just tells')),
  field('Title', h('input', { required: true, value: r.title, oninput: type('title'), autocomplete: 'off' }), 'Short, the way you would say it.'),
  field('Guidance agents read (optional)', h('textarea', { rows: 3, value: r.body, oninput: type('body') })),
  field('Applies to', pick('project', [['', 'Everywhere'], ...app.status.projects.map(p => [p.id, p.name])], 'Applies to', v => v || null)),
  h('div.actions', h('button.btn', { type: 'button', onclick: () => { editing = null; app.render(); } }, 'Cancel'), h('button.btn.primary', { type: 'submit' }, 'Save rule')));
}

function card(app, r) {
  const scope = r.project ? `Only in ${app.status.projects.find(p => p.id === r.project)?.name || r.project}` : null;
  return h(`li.rule${r.enabled ? '' : '.off'}`, { 'data-key': `rule-${r.id}` },
    h('div.rule-text',
      h('h3', r.title),
      sentence(r),
      r.body ? h('p.guidance', r.body) : null,
      scope || !r.enabled ? h('p.meta', [scope, r.enabled ? null : 'Switched off'].filter(Boolean).join('. ')) : null),
    h('div.rule-tools',
      h('label.switch',
        h('input', { type: 'checkbox', role: 'switch', checked: r.enabled, 'aria-label': `Rule on: ${r.title}`, onchange: async e => {
          const box = e.currentTarget;
          await act(box, () => save({ ...r, enabled: box.checked }));
          app.refresh();
        } }),
        h('span.track')),
      h('button.link', { type: 'button', onclick: () => { editing = { ...r }; app.render(); document.querySelector('.ruleform select')?.focus(); } }, 'Edit'),
      h('button.link', { type: 'button', onclick: async e => {
        const el = e.currentTarget;
        if (await confirmBox({ title: 'Remove this rule?', text: r.title, confirm: 'Remove rule', danger: true }) && await act(el, () => op('rule.remove', { id: r.id }))) app.refresh();
      } }, 'Remove')));
}

export function render({ rules, presets }, app) {
  return h('div.view.rules', { 'data-key': 'rules' },
    h('header.viewhead',
      h('div', h('h1', 'Rules'), h('p.sub', 'How this team works together. People read them here; agents are told them as they work.')),
      h('button.btn.primary', { type: 'button', onclick: () => { editing = blank(app); app.render(); document.querySelector('.ruleform select')?.focus(); } }, 'Write a rule')),
    editing && !editing.id ? form(app) : null,
    rules.length ? h('ul.rulelist', rules.map(r => (editing?.id === r.id ? h('li', { 'data-key': `rule-edit-${r.id}` }, form(app)) : card(app, r))))
      : empty('No rules yet', h('p', 'Write your own, or start from one of these.')),
    h('section.presets', h('h2', 'Start from'), h('div.cards', presets.map(p => h('article.preset', { 'data-key': p.id },
      h('h3', p.name), h('p', p.about),
      h('ul', p.rules.map(r => h('li', r.title))),
      h('button.btn', { type: 'button', 'aria-label': `Add the ${p.name} rules`, onclick: async e => {
        if (await act(e.currentTarget, () => op('rule.preset', app.project ? { id: p.id, project: app.project } : { id: p.id }))) { toast(`${p.name} rules added`); app.refresh(); }
      } }, 'Add these rules'))))));
}
export function leave() { editing = null; }
