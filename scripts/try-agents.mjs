#!/usr/bin/env node
// Checks that Agent Board still works inside the real agent programs. An agent's update can change
// its hooks, and only the real program shows that.
//   node scripts/try-agents.mjs path/to/agentboard [claude codex opencode]
// Runs each agent from the PATH in a scratch home, against a scripted model on this machine. It needs
// no account and sends nothing out. The model asks for one harmless command, and the script then looks
// at what the agent showed it: the briefing, a message sent before the start, and one sent meanwhile.
import { execFileSync, spawn } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

const [program, ...named] = process.argv.slice(2);
if (!program) {
  console.error('usage: node scripts/try-agents.mjs path/to/agentboard [claude codex opencode]');
  process.exit(1);
}
const agentboard = resolve(program);
const COMMAND = 'echo hello';

// --- The scripted model, in the three dialects that agents speak ---

const sse = (events) => events.map(([name, data]) => `${name ? `event: ${name}\n` : ''}data: ${typeof data === 'string' ? data : JSON.stringify(data)}\n\n`).join('');

const dialects = {
  '/v1/messages': (q, id, answer) => {
    const tool = q.tools?.find((t) => t.name === 'Bash')?.name;
    const use = tool && answer(q.messages);
    const block = use ? { type: 'tool_use', id: `toolu_${id}`, name: tool, input: {} } : { type: 'text', text: '' };
    const delta = use ? { type: 'input_json_delta', partial_json: JSON.stringify({ command: COMMAND, description: 'say hello' }) } : { type: 'text_delta', text: 'Done.' };
    const message = { id: `msg_${id}`, type: 'message', role: 'assistant', model: q.model, stop_reason: null, stop_sequence: null, usage: { input_tokens: 1, output_tokens: 1 } };
    if (!q.stream) return { ...message, content: [{ type: 'text', text: 'Done.' }], stop_reason: 'end_turn' };
    return sse([
      ['message_start', { type: 'message_start', message: { ...message, content: [] } }],
      ['content_block_start', { type: 'content_block_start', index: 0, content_block: block }],
      ['content_block_delta', { type: 'content_block_delta', index: 0, delta }],
      ['content_block_stop', { type: 'content_block_stop', index: 0 }],
      ['message_delta', { type: 'message_delta', delta: { stop_reason: use ? 'tool_use' : 'end_turn', stop_sequence: null }, usage: { output_tokens: 1 } }],
      ['message_stop', { type: 'message_stop' }],
    ]);
  },
  '/v1/responses': (q, id, answer) => {
    const tool = q.tools?.map((t) => t.name).find((n) => ['exec_command', 'shell_command', 'shell'].includes(n));
    const input = { exec_command: { cmd: COMMAND }, shell_command: { command: COMMAND }, shell: { command: ['sh', '-c', COMMAND] } }[tool];
    const item = tool && answer(q.input)
      ? { type: 'function_call', id: `fc_${id}`, call_id: `call_${id}`, name: tool, arguments: JSON.stringify(input) }
      : { type: 'message', id: `msg_${id}`, role: 'assistant', content: [{ type: 'output_text', text: 'Done.', annotations: [] }] };
    const usage = { input_tokens: 1, output_tokens: 1, total_tokens: 2, input_tokens_details: null, output_tokens_details: null };
    return sse([
      ['response.created', { type: 'response.created', response: { id: `r_${id}` } }],
      ['response.output_item.done', { type: 'response.output_item.done', output_index: 0, item }],
      ['response.completed', { type: 'response.completed', response: { id: `r_${id}`, usage } }],
    ]);
  },
  '/v1/chat/completions': (q, id, answer) => {
    const tool = q.tools?.map((t) => t.function?.name).find((n) => ['bash', 'shell'].includes(n));
    const use = tool && answer(q.messages);
    const call = { index: 0, id: `call_${id}`, type: 'function', function: { name: tool, arguments: JSON.stringify({ command: COMMAND, description: 'say hello' }) } };
    const chunk = (delta, finish_reason) => ({ id: `c_${id}`, object: 'chat.completion.chunk', created: 1, model: q.model, choices: [{ index: 0, delta, finish_reason }] });
    return sse([
      [null, chunk({ role: 'assistant', ...(use ? { tool_calls: [call] } : { content: 'Done.' }) }, null)],
      [null, { ...chunk({}, use ? 'tool_calls' : 'stop'), usage: { prompt_tokens: 1, completion_tokens: 1, total_tokens: 2 } }],
      [null, '[DONE]'],
    ]);
  },
};

/** `during` runs once, while the agent waits for its first answer. Resolves to { url, seen, close }. */
async function model(during) {
  const seen = []; // what the agent showed the model, one text per request with tools
  let n = 0;
  const server = createServer((request, response) => {
    let body = '';
    request.on('data', (data) => (body += data));
    request.on('end', () => {
      const path = new URL(request.url, 'http://model').pathname;
      const dialect = dialects[path];
      if (!dialect || request.method !== 'POST') return response.writeHead(404, { 'content-type': 'application/json' }).end('{}');
      const q = JSON.parse(body);
      const reply = dialect(q, ++n, (messages) => {
        seen.push(JSON.stringify(messages));
        if (seen.length === 1) during();
        return seen.length === 1;
      });
      if (typeof reply === 'string') response.writeHead(200, { 'content-type': 'text/event-stream' }).end(reply);
      else response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(reply));
    });
  });
  await new Promise((ready) => server.listen(0, '127.0.0.1', ready));
  return { url: `http://127.0.0.1:${server.address().port}`, seen, close: () => server.close() };
}

// --- The agents ---

const PROMPT = 'Say hello with a command.';
const agents = {
  claude: {
    env: (url) => ({ ANTHROPIC_BASE_URL: url, ANTHROPIC_API_KEY: 'none', CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: '1', DISABLE_AUTOUPDATER: '1' }),
    args: ['-p', PROMPT, '--allowedTools', 'Bash'],
  },
  codex: {
    prepare: (home, repo, url) => {
      mkdirSync(join(home, '.codex'));
      const provider = `[model_providers.scripted]\nname = "Scripted"\nbase_url = "${url}/v1"\nwire_api = "responses"\n`;
      writeFileSync(join(home, '.codex/config.toml'), `model = "gpt-5"\nmodel_provider = "scripted"\n${provider}[projects.${JSON.stringify(repo)}]\ntrust_level = "trusted"\n`);
    },
    // People approve the hooks once, with /hooks. There is nobody here to do that.
    args: ['exec', '--dangerously-bypass-hook-trust', PROMPT],
  },
  opencode: {
    prepare: (home, repo, url) => {
      mkdirSync(join(home, '.config/opencode'), { recursive: true });
      const options = { baseURL: `${url}/v1`, apiKey: 'none' };
      const models = { m1: { name: 'm1', limit: { context: 200000, output: 8000 } } };
      const config = opencodeMajor() >= 2
        ? { providers: { scripted: { name: 'Scripted', package: 'aisdk:@ai-sdk/openai-compatible', settings: options, models } } }
        : { provider: { scripted: { name: 'Scripted', npm: '@ai-sdk/openai-compatible', options, models } } };
      writeFileSync(join(home, '.config/opencode/opencode.json'), JSON.stringify({ model: 'scripted/m1', ...config }));
    },
    args: () => (opencodeMajor() >= 2 ? ['run', '--standalone', '--auto', PROMPT] : ['run', PROMPT]),
  },
};
const versionOf = (name, env = process.env) => execFileSync(name, ['--version'], { encoding: 'utf8', env, shell: process.platform === 'win32' }).trim().split('\n').at(-1);
let major;
const opencodeMajor = () => (major ??= Number(versionOf('opencode').match(/(\d+)\./)?.[1] ?? 2));

function run(command, args, options) {
  return new Promise((resolve) => {
    let output = '';
    const child = spawn(command, args, { ...options, stdio: ['ignore', 'pipe', 'pipe'], shell: process.platform === 'win32' });
    const timer = setTimeout(() => child.kill('SIGKILL'), 120_000);
    for (const stream of [child.stdout, child.stderr]) stream.on('data', (data) => (output += data));
    child.on('error', (error) => (output += error));
    child.on('close', (code) => { clearTimeout(timer); resolve({ code, output }); });
  });
}

async function tryAgent(name) {
  const agent = agents[name];
  const temp = mkdtempSync(join(tmpdir(), `agentboard-${name}-`));
  const [home, repo, tmp] = ['home', 'web', 'tmp'].map((name) => join(temp, name));
  for (const folder of [home, repo, tmp]) mkdirSync(folder);
  // Nothing of the person who runs this: no settings, no keys, no session they are in.
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !/^(CLAUDE|ANTHROPIC|OPENAI|CODEX|OPENCODE|AGENTBOARD|XDG)/.test(key)));
  Object.assign(env, { HOME: home, USERPROFILE: home, TMPDIR: tmp });
  const board = (args, more) => execFileSync(agentboard, args, { cwd: repo, env: { ...env, ...more }, encoding: 'utf8' });
  const other = (text) => board(['send', text, '--for', 'agents', '--fyi'], { AGENTBOARD_AGENT: 'other', AGENTBOARD_SESSION: 'other' });
  const scripted = await model(() => other('SENT-MEANWHILE'));
  try {
    execFileSync('git', ['init', '-q'], { cwd: repo, env });
    agent.prepare?.(home, repo, scripted.url);
    if (name === 'claude') mkdirSync(join(home, '.claude'));
    board(['setup', name]);
    other('SENT-BEFORE');
    const args = typeof agent.args === 'function' ? agent.args() : agent.args;
    const { code, output } = await run(name, args, { cwd: repo, env: { ...env, ...agent.env?.(scripted.url) } });
    const { seen } = scripted;
    const sessions = JSON.parse(board(['people', '--json'])).flatMap((person) => person.sessions ?? []);
    const checks = {
      'it finished': code === 0,
      'it got the briefing': seen[0]?.includes('The board now'),
      'it got a message from before it started': seen[0]?.includes('SENT-BEFORE'),
      'it got a message while it worked': seen.slice(1).some((text) => text.includes('SENT-MEANWHILE')),
      'the board knew its session': board(['log', '--json']).includes(`"${name}"`) || sessions.some((s) => s.agent === name),
    };
    const good = Object.values(checks).every(Boolean);
    // In one piece: the agents run at the same time.
    const report = [`${name}: ${versionOf(name, env)}`, ...Object.entries(checks).map(([what, fine]) => `  ${fine ? 'ok  ' : 'FAIL'} ${what}`)];
    if (!good) report.push(`  --- its output (exit code ${code}, ${seen.length} requests)`, output.slice(-3000));
    console.log(report.join('\n'));
    return good;
  } finally {
    scripted.close();
    rmSync(temp, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  }
}

const names = named.length ? named : Object.keys(agents);
const unknown = names.find((name) => !agents[name]);
if (unknown) throw new Error(`no agent '${unknown}': ${Object.keys(agents).join(', ')}`);
const missing = names.filter((name) => { try { versionOf(name); } catch { return true; } });
if (missing.length) {
  console.error(`not installed: ${missing.join(', ')}. Install it, or name the agents to try after the path.`);
  process.exit(1);
}
const results = await Promise.all(names.map(tryAgent));
process.exit(results.every(Boolean) ? 0 : 1);
