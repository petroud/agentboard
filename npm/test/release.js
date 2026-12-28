// A fake GitHub release on a local web server, for the tests here. Its `agentboard` is a small script, or cmd.exe on
// Windows.
import { execFileSync, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { chmodSync, copyFileSync, cpSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

export const windows = process.platform === 'win32';
export const repo = fileURLToPath(new URL('../..', import.meta.url));
export const { version } = JSON.parse(readFileSync(join(repo, 'npm/package.json'), 'utf8'));
export const target = {
  'linux-x64': 'x86_64-unknown-linux-musl',
  'linux-arm64': 'aarch64-unknown-linux-musl',
  'darwin-x64': 'x86_64-apple-darwin',
  'darwin-arm64': 'aarch64-apple-darwin',
  'win32-x64': 'x86_64-pc-windows-msvc',
}[`${process.platform}-${process.arch}`];
export const archive = `agentboard-${target}.${windows ? 'zip' : 'tar.gz'}`;

const SCRIPT = `#!/bin/sh
case "$1" in
  exit) exit "$2" ;;
  say) shift; echo "$@" ;;
  cat) cat ;;
  die) kill -KILL $$ ;;
  wait) trap 'echo stopped; exit 42' TERM; echo ready; while :; do sleep 0.05; done ;;
  sleep) echo ready; exec sleep 30 ;;
  --version) echo "agentboard ${version}" ;;
esac
`;
/** Arguments that make the fake binary do something. */
export const exit = (code) => (windows ? ['/d', '/c', `exit ${code}`] : ['exit', String(code)]);
export const say = (text) => (windows ? ['/d', '/c', `echo ${text}`] : ['say', text]);

/** A temporary folder, the fake release, and an installed copy of the npm package. */
export async function setup(t) {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'agentboard-test-')));
  const stage = join(dir, 'stage');
  mkdirSync(stage);
  const program = join(stage, windows ? 'agentboard.exe' : 'agentboard');
  if (windows) copyFileSync(process.env.ComSpec, program);
  else writeFileSync(program, SCRIPT);
  chmodSync(program, 0o755);
  writeFileSync(join(stage, 'LICENSE'), 'MIT');
  const tar = windows ? join(process.env.SystemRoot, 'System32', 'tar.exe') : 'tar';
  execFileSync(tar, [...(windows ? ['-a', '-cf'] : ['-czf']), join(dir, archive), '-C', stage, windows ? 'agentboard.exe' : 'agentboard', 'LICENSE']);

  const data = readFileSync(join(dir, archive));
  const hash = createHash('sha256').update(data).digest('hex');
  const served = { [archive]: data, SHA256SUMS: `${'0'.repeat(64)}  agentboard-other.tar.gz\n${hash}  ${archive}\n` };
  const requests = [];
  const server = createServer((request, response) => {
    requests.push(request.url);
    const [, folder, file] = /\/(download\/v[^/]+|latest\/download)\/([^/]+)$/.exec(request.url) ?? [];
    if (request.url.startsWith('/moved/')) {
      response.writeHead(302, { location: request.url.replace('/moved', '') }).end();
    } else if (served[file] && (folder === 'latest/download' || folder === `download/v${version}`)) {
      response.end(served[file]);
    } else {
      response.writeHead(404).end('not here');
    }
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const base = `http://127.0.0.1:${server.address().port}`;
  t.after(() => {
    server.closeAllConnections?.();
    server.close();
    rmSync(dir, { recursive: true, force: true, maxRetries: 5 });
  });

  const root = join(dir, 'node_modules', '@petroud', 'agentboard');
  mkdirSync(root, { recursive: true });
  cpSync(join(repo, 'npm/bin'), join(root, 'bin'), { recursive: true });
  cpSync(join(repo, 'npm/package.json'), join(root, 'package.json'));
  const checksums = (content = { version, files: { [archive]: hash } }) =>
    writeFileSync(join(root, 'checksums.json'), JSON.stringify(content));
  checksums();

  const home = join(dir, 'home');
  const env = { ...process.env, AGENTBOARD_HOME: home, AGENTBOARD_DOWNLOAD_BASE: base };
  for (const name of Object.keys(env)) if (/^(AGENTBOARD_BINARY|(https?|no|all)_proxy)$/i.test(name)) delete env[name];
  const launcher = join(root, 'bin', 'agentboard.js');
  return { dir, root, home, env, base, served, requests, checksums, hash, launcher };
}

/** Runs a command to its end. `started` gets the process and the output so far. */
export function run(command, args, { env, input = '', started, cwd } = {}) {
  return new Promise((resolve, reject) => {
    const child = spawn(command, args, { env, cwd });
    const result = { stdout: '', stderr: '' };
    child.stdout.on('data', (data) => {
      result.stdout += data;
      started?.(child, result.stdout);
    });
    child.stderr.on('data', (data) => (result.stderr += data));
    child.stdin.on('error', () => {});
    child.stdin.end(input);
    child.on('error', reject);
    child.on('close', (code, signal) => resolve({ ...result, code, signal }));
  });
}
