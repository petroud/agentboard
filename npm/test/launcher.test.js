// Tests of the npm launcher (bin/agentboard.js) with a fake release from release.js.
import assert from 'node:assert/strict';
import { existsSync, mkdirSync, readdirSync, rmSync, utimesSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { archive, exit, run, say, setup, version, windows } from './release.js';

const agentboard = (s, args, options = {}) => run(process.execPath, [s.launcher, ...args], { env: s.env, ...options });
const cached = (s) => join(s.home, 'cache', version, windows ? 'agentboard.exe' : 'agentboard');
const cacheEntries = (s) => (existsSync(join(s.home, 'cache')) ? readdirSync(join(s.home, 'cache')) : []);

test('downloads once, then runs from the cache, and leaves stdout to the binary', async (t) => {
  const s = await setup(t);
  const first = await agentboard(s, say('hello'));
  assert.deepEqual([first.stdout.trim(), first.stderr, first.code], ['hello', '', 0]);
  assert.deepEqual(s.requests, [`/download/v${version}/${archive}`]);
  const second = await agentboard(s, say('again'));
  assert.equal(second.stdout.trim(), 'again');
  assert.equal(s.requests.length, 1);
  assert.deepEqual(cacheEntries(s), [version]);
});

test('follows redirects', async (t) => {
  const s = await setup(t);
  s.env.AGENTBOARD_DOWNLOAD_BASE = `${s.base}/moved/`;
  assert.equal((await agentboard(s, say('hello'))).stdout.trim(), 'hello');
});

test('passes stdin through', { skip: windows }, async (t) => {
  const s = await setup(t);
  assert.equal((await agentboard(s, ['cat'], { input: '{"jsonrpc":"2.0"}\n' })).stdout, '{"jsonrpc":"2.0"}\n');
});

test('refuses a download that does not match its checksum', async (t) => {
  const s = await setup(t);
  s.checksums({ version, files: { [archive]: 'a'.repeat(64) } });
  const result = await agentboard(s, say('hello'));
  assert.equal(result.code, 1);
  assert.equal(result.stdout, '');
  assert.match(result.stderr, /does not match its checksum/);
  assert.deepEqual(cacheEntries(s), []);
});

test('refuses to download without a checksum', async (t) => {
  const s = await setup(t);
  const missing = [
    () => rmSync(join(s.root, 'checksums.json')),
    () => s.checksums({ version, files: {} }),
    () => s.checksums({ version: '0.0.1', files: { [archive]: s.hash } }),
  ];
  for (const prepare of missing) {
    prepare();
    const result = await agentboard(s, say('hello'));
    assert.equal(result.code, 1);
    assert.equal(result.stdout, '');
    assert.match(result.stderr, /no checksum is known/);
  }
  assert.deepEqual(s.requests, []);
});

test('in a git checkout it takes the checksum from the release and says so', async (t) => {
  const s = await setup(t);
  rmSync(join(s.root, 'checksums.json'));
  writeFileSync(join(s.root, '..', 'Cargo.toml'), '');
  const result = await agentboard(s, say('hello'));
  assert.equal(result.stdout.trim(), 'hello');
  assert.match(result.stderr, /checksum comes from the release itself/);
  s.served.SHA256SUMS = `${'b'.repeat(64)}  ${archive}\n`;
  rmSync(s.home, { recursive: true });
  assert.match((await agentboard(s, say('hello'))).stderr, /does not match its checksum/);
});

test('explains a release that is not there', async (t) => {
  const s = await setup(t);
  delete s.served[archive];
  const result = await agentboard(s, say('hello'));
  assert.equal(result.code, 1);
  assert.match(result.stderr, /could not download .*: the server answered 404/);
});

test('names the way out on an unsupported platform', async (t) => {
  const s = await setup(t);
  const preload = fileURLToPath(new URL('unsupported.cjs', import.meta.url));
  const result = await run(process.execPath, ['--require', preload, s.launcher], { env: s.env });
  assert.equal(result.code, 1);
  assert.match(result.stderr, /no ready-made binary for sunos .*\n.*cargo install .*petroud\/agentboard/);
});

test('runs AGENTBOARD_BINARY without downloading, and says when it is not there', async (t) => {
  const s = await setup(t);
  s.env.AGENTBOARD_BINARY = join(s.dir, 'stage', windows ? 'agentboard.exe' : 'agentboard');
  assert.equal((await agentboard(s, say('mine'))).stdout.trim(), 'mine');
  assert.deepEqual(s.requests, []);
  s.env.AGENTBOARD_BINARY = join(s.dir, 'nowhere');
  const result = await agentboard(s, say('mine'));
  assert.equal(result.code, 1);
  assert.match(result.stderr, /could not start .*nowhere/);
});

test('launches at the same moment all work and leave one binary', async (t) => {
  const s = await setup(t);
  const results = await Promise.all([1, 2, 3, 4, 5].map((n) => agentboard(s, say(`run ${n}`))));
  assert.deepEqual(results.map((r) => r.stdout.trim()), ['run 1', 'run 2', 'run 3', 'run 4', 'run 5']);
  assert.deepEqual(cacheEntries(s), [version]);
  assert.deepEqual(readdirSync(join(s.home, 'cache', version)).length, 1);
});

test('removes older versions and abandoned downloads, keeps newer ones', async (t) => {
  const s = await setup(t);
  const cache = join(s.home, 'cache');
  for (const name of ['0.0.9', '99.0.0', 'notes', '.tmp-old', '.tmp-new']) mkdirSync(join(cache, name), { recursive: true });
  const longAgo = new Date(Date.now() - 2 * 3600_000);
  utimesSync(join(cache, '.tmp-old'), longAgo, longAgo);
  await agentboard(s, say('hello'));
  assert.deepEqual(cacheEntries(s).sort(), ['.tmp-new', version, '99.0.0', 'notes'].sort());
  assert.ok(existsSync(cached(s)));
});

test('exits with the code of the binary', async (t) => {
  const s = await setup(t);
  assert.equal((await agentboard(s, exit(0))).code, 0);
  assert.equal((await agentboard(s, exit(7))).code, 7);
});

test('forwards signals and ends the way the binary ended', { skip: windows }, async (t) => {
  const s = await setup(t);
  const kill = (signal) => {
    let sent = false;
    return (child, stdout) => {
      if (!sent && stdout.includes('ready')) sent = child.kill(signal);
    };
  };
  const handled = await agentboard(s, ['wait'], { started: kill('SIGTERM') });
  assert.deepEqual([handled.stdout, handled.code, handled.signal], ['ready\nstopped\n', 42, null]);
  for (const signal of ['SIGTERM', 'SIGINT', 'SIGHUP']) {
    const ended = await agentboard(s, ['sleep'], { started: kill(signal) });
    assert.deepEqual([ended.code, ended.signal], [null, signal]);
  }
  assert.equal((await agentboard(s, ['die'])).code, 137);
});

const [major, minor] = process.versions.node.split('.').map(Number);
const proxySupported = major > 24 || (major === 24 && minor >= 5) || (major === 22 && minor >= 21);
test('uses the proxy from the environment', { skip: !proxySupported }, async (t) => {
  const s = await setup(t);
  const seen = [];
  const proxy = createServer((request, response) => {
    seen.push(request.url);
    response.end(s.served[archive]);
  });
  await new Promise((resolve) => proxy.listen(0, '127.0.0.1', resolve));
  t.after(() => proxy.close());
  s.env.HTTP_PROXY = `http://127.0.0.1:${proxy.address().port}`;
  s.env.AGENTBOARD_DOWNLOAD_BASE = 'http://release.invalid';
  const result = await agentboard(s, say('through the proxy'));
  assert.equal(result.stderr, '');
  assert.equal(result.stdout.trim(), 'through the proxy');
  assert.deepEqual(seen, [`http://release.invalid/download/v${version}/${archive}`]);
});
