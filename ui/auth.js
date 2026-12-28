// The screens for people who are not signed in: sign in with a key, or join with an invite link.
import { h, request, page, logo, field, copyBlock, act, clock, when } from './lib.js';
import { agentSetup } from './setup.js';

const gate = (...kids) => h('div.gate', h('main.gatecard', { id: 'main', tabindex: '-1' }, logo(), ...kids));

/** The sign-in screen. It calls `done` after the board accepted the key. */
export function loginScreen(done) {
  const error = h('p.formerror', { role: 'alert' });
  return gate(
    h('h1', 'Sign in to your board'),
    h('p', 'Paste a person’s key. Agent keys work for agents only.'),
    h('form', {
      onsubmit: async e => {
        e.preventDefault();
        const token = e.target.elements.token.value.trim();
        error.textContent = '';
        try { page.set((await request('/api/login', { token }, { quiet401: true })).page); done(); }
        catch (err) { error.textContent = err.status === 401 || err.status === 403 ? 'That key did not work. Check that it is complete and still valid.' : err.message; }
      },
    },
    field('Key', h('input', { name: 'token', type: 'password', required: true, placeholder: 'agentboard_…', autocomplete: 'current-password' })),
    error,
    h('button.btn.primary', { type: 'submit' }, 'Sign in')),
    h('p.meta', 'On the computer that runs the board, npx @petroud/agentboard open signs you in. Elsewhere, ask someone on the board for an invite link.'));
}

/** The page behind an invite link. The code comes after the # in the address, so no server log has it. */
export async function joinScreen(code) {
  let invite;
  try {
    if (!code) throw new Error('missing');
    invite = await request('/api/invite', { code }, { quiet401: true });
  } catch (e) {
    return gate(h('h1', 'This invite does not work'),
      h('p', e.status === 0 ? e.message : 'It may have expired, been used already, or lost a few characters. Ask for a new link.'),
      h('a.btn', { href: '/' }, 'Go to sign in'));
  }
  const error = h('p.formerror', { role: 'alert' });
  let handleTouched = false; // until the person types a handle, we suggest one from the name
  return gate(
    h('h1', `Join ${invite.board}`),
    h('p', `${invite.invited_by} invited you as ${invite.role === 'owner' ? 'an owner' : 'a member'}. The invite is good until ${when(invite.expires)}.`),
    h('form', {
      onsubmit: async e => {
        e.preventDefault();
        const f = e.target.elements;
        error.textContent = '';
        await act(e.submitter, async () => {
          try {
            const r = await request('/api/join', { code, name: f.name.value.trim(), handle: f.handle.value.trim() }, { quiet401: true });
            page.set(r.page);
            document.getElementById('app').replaceChildren(welcomed(r));
          } catch (err) { error.textContent = err.message; }
        });
      },
    },
    field('Your name', h('input', { name: 'name', required: true, autocomplete: 'name', oninput: e => {
      if (!handleTouched) e.target.form.elements.handle.value = e.target.value.trim().toLowerCase().split(/\s+/)[0].replace(/[^a-z0-9-]/g, '');
    } })),
    field('Handle', h('input', { name: 'handle', required: true, pattern: '[a-z0-9][a-z0-9\\-]*', autocomplete: 'username', oninput: () => { handleTouched = true; } }), 'Lower-case letters, numbers and hyphens. Others use it to write to you.'),
    error,
    h('button.btn.primary', { type: 'submit' }, 'Join the board')),
    h('details', h('summary', 'Join from a terminal instead'),
      h('p', 'Do this on the computer where your coding agents run: it connects them too. Use it in place of the form, as the invite works once.'),
      copyBlock(`npx @petroud/agentboard join ${location.origin}\nnpx @petroud/agentboard setup`),
      h('p', 'It asks for the invite’s code:'),
      copyBlock(code)));
}

/** The new person's key and what to do next. The board never shows this key again. */
function welcomed({ person, human_token, agent_token }) {
  return gate(
    h('h1', `You’re in, ${person.name}`),
    h('p', 'This key is shown once. Keep it somewhere safe: it is how you sign in on another device, and how you connect your agents.'),
    h('h2', 'Your key'),
    copyBlock(human_token),
    h('h2', 'Connect your coding agent'),
    agentSetup({ mode: 'hub', url: location.origin }, agent_token),
    h('a.btn.primary', { href: '/' }, 'Open the board'));
}
