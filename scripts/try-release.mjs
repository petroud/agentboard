#!/usr/bin/env node
// Installs a finished release the way people will, before it is published: serves the archives from
// a local web server and runs them through the npm launcher and install.sh.
//   node scripts/try-release.mjs dist      (dist holds the archives and SHA256SUMS)
import { spawn } from 'node:child_process';
import { createReadStream, existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { basename, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const repo = fileURLToPath(new URL('..', import.meta.url));
const dist = process.argv[2] ?? 'dist';
const { version } = JSON.parse(readFileSync(join(repo, 'npm/package.json'), 'utf8'));

const server = createServer((request, response) => {
  const file = join(dist, basename(request.url));
  if (existsSync(file)) createReadStream(file).pipe(response);
  else response.writeHead(404).end();
});
await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
const temp = mkdtempSync(join(tmpdir(), 'agentboard-try-'));
const env = { ...process.env, AGENTBOARD_HOME: join(temp, 'home'), AGENTBOARD_INSTALL_DIR: join(temp, 'bin'), AGENTBOARD_DOWNLOAD_BASE: `http://127.0.0.1:${server.address().port}` };

function run(command, args) {
  return new Promise((resolve, reject) => {
    let output = '';
    const child = spawn(command, args, { env, cwd: repo, stdio: ['ignore', 'pipe', 'inherit'] });
    child.stdout.on('data', (data) => (output += data));
    child.on('error', reject);
    child.on('close', (code) => (code === 0 ? resolve(output.trim()) : reject(new Error(`${command} ${args.join(' ')} ended with ${code}\n${output}`))));
  });
}

try {
  const commands = [[process.execPath, ['npm/bin/agentboard.js', '--version']]];
  if (process.platform !== 'win32') commands.push(['sh', ['install.sh']], [join(temp, 'bin', 'agentboard'), ['--version']]);
  for (const [command, args] of commands) {
    const output = await run(command, args);
    console.log(output);
    if (!output.split(/\s/).includes(version)) throw new Error(`expected version ${version}`);
  }
} finally {
  server.close();
  rmSync(temp, { recursive: true, force: true, maxRetries: 5 });
}
