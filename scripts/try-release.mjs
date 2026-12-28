#!/usr/bin/env node
// Installs a finished release the way people will, before it is published. It serves the archives from
// a local web server, runs them through npx and install.sh, and connects an agent in a scratch home.
//   node scripts/try-release.mjs dist      (dist holds the archives; run prepare-npm.mjs first)
import { spawn } from 'node:child_process';
import { createReadStream, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { basename, join, resolve as absolute } from 'node:path';
import { fileURLToPath } from 'node:url';

const repo = fileURLToPath(new URL('..', import.meta.url));
const dist = absolute(process.argv[2] ?? 'dist');
const { version } = JSON.parse(readFileSync(join(repo, 'npm/package.json'), 'utf8'));

const server = createServer((request, response) => {
  const file = join(dist, basename(request.url));
  if (existsSync(file)) createReadStream(file).pipe(response);
  else response.writeHead(404).end();
});
await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
const temp = mkdtempSync(join(tmpdir(), 'agentboard-try-'));
// Nothing of the person who runs this: no settings, no board, no agent session.
const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !/^(CLAUDE|AGENTBOARD)/.test(key)));
Object.assign(env, { HOME: temp, USERPROFILE: temp, npm_config_cache: join(temp, 'npm') });
Object.assign(env, { AGENTBOARD_HOME: join(temp, 'board'), AGENTBOARD_INSTALL_DIR: join(temp, 'bin'), AGENTBOARD_DOWNLOAD_BASE: `http://127.0.0.1:${server.address().port}` });

function run(command, args) {
  return new Promise((resolve, reject) => {
    let output = '';
    // npm and npx are .cmd files on Windows. Those need a shell, and Node does not quote for a shell.
    const shell = process.platform === 'win32' && /^np[mx]$/.test(command);
    const quoted = shell ? args.map((arg) => (/\s/.test(arg) ? `"${arg}"` : arg)) : args;
    const child = spawn(command, quoted, { env, cwd: temp, stdio: ['ignore', 'pipe', 'inherit'], shell });
    child.stdout.on('data', (data) => (output += data));
    child.on('error', reject);
    child.on('close', (code) => (code === 0 ? resolve(output.trim()) : reject(new Error(`${command} ${args.join(' ')} ended with ${code}\n${output}`))));
  });
}

try {
  // The package as npm will serve it, so that a file missing from it shows up here.
  await run('npm', ['pack', join(repo, 'npm'), '--pack-destination', temp]);
  const packed = join(temp, `petroud-agentboard-${version}.tgz`);
  const npx = (...args) => ['npx', ['--yes', '--package', packed, 'agentboard', ...args]];
  const commands = [npx('--version')];
  if (process.platform !== 'win32') commands.push(['sh', [join(repo, 'install.sh')]], [join(temp, 'bin', 'agentboard'), ['--version']]);
  for (const [command, args] of commands) {
    const output = await run(command, args);
    console.log(output);
    if (!output.split(/\s/).includes(version)) throw new Error(`expected version ${version}`);
  }

  // The first minutes with it: connect an agent, claim a task, disconnect again.
  const settings = join(temp, '.claude/settings.json');
  const before = '{\n  "theme": "dark"\n}\n';
  mkdirSync(join(temp, '.claude'));
  writeFileSync(settings, before);
  await run(...npx('setup', 'claude'));
  if (!readFileSync(settings, 'utf8').includes('hook')) throw new Error('setup added no hooks');
  await run(...npx('claim', 'web/try-it', 'see if it works'));
  const status = await run(...npx('status', '--all'));
  if (!status.includes('see if it works')) throw new Error(`the claim is not on the board:\n${status}`);
  await run(...npx('setup', 'claude', '--undo'));
  if (readFileSync(settings, 'utf8') !== before) throw new Error('--undo left something behind');
  console.log('setup, claim and undo work');
} finally {
  server.close();
  rmSync(temp, { recursive: true, force: true, maxRetries: 5 });
}
