// Tests of install.sh at the root of the repository, with the fake release from release.js.
import assert from 'node:assert/strict';
import { existsSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';
import { archive, repo, run, setup, version, windows } from './release.js';

const script = join(repo, 'install.sh');
const options = { skip: windows };

async function prepare(t) {
  const s = await setup(t);
  const dir = join(s.dir, 'a folder', 'bin');
  s.env.AGENTBOARD_INSTALL_DIR = dir;
  return { ...s, bin: join(dir, 'agentboard'), dir, install: (input = readFileSync(script)) => run('sh', ['-s'], { env: s.env, input }) };
}

test('installs the latest release and says when the folder is not on PATH', options, async (t) => {
  const s = await prepare(t);
  const result = await s.install();
  assert.equal(result.code, 0, result.stderr);
  assert.match(result.stdout, new RegExp(`Installed agentboard ${version} to `));
  assert.match(result.stdout, /is not on your PATH/);
  assert.deepEqual(s.requests, ['/latest/download/SHA256SUMS', `/latest/download/${archive}`]);
  assert.equal((await run(s.bin, ['say', 'hello'], { env: s.env })).stdout, 'hello\n');
});

test('installs a chosen version, over an older one', options, async (t) => {
  const s = await prepare(t);
  s.env.AGENTBOARD_VERSION = `v${version}`;
  s.env.PATH = `${s.env.PATH}:${s.dir}`;
  await s.install();
  writeFileSync(s.bin, 'old');
  const result = await s.install();
  assert.match(result.stdout, /Start with: agentboard /);
  assert.equal(s.requests.at(-1), `/download/v${version}/${archive}`);
  assert.deepEqual(readdirSync(s.dir), ['agentboard']);
  assert.equal((await run(s.bin, ['--version'], { env: s.env })).stdout, `agentboard ${version}\n`);
});

test('uses ~/.local/bin by default', options, async (t) => {
  const s = await prepare(t);
  delete s.env.AGENTBOARD_INSTALL_DIR;
  s.env.HOME = s.home;
  assert.equal((await s.install()).code, 0);
  assert.ok(existsSync(join(s.home, '.local/bin/agentboard')));
});

test('installs nothing on a wrong or missing checksum', options, async (t) => {
  const s = await prepare(t);
  for (const [sums, message] of [
    [`${'a'.repeat(64)}  ${archive}\n`, /does not match its checksum/],
    [`${'a'.repeat(64)}  agentboard-other.tar.gz\n`, /has no line for/],
  ]) {
    s.served.SHA256SUMS = sums;
    const result = await s.install();
    assert.equal(result.code, 1);
    assert.match(result.stderr, message);
  }
  delete s.served.SHA256SUMS;
  assert.match((await s.install()).stderr, /could not download .*SHA256SUMS/);
  assert.equal(existsSync(s.dir), false);
});

test('a script cut off anywhere installs nothing', options, async (t) => {
  const s = await prepare(t);
  const whole = readFileSync(script, 'utf8').trimEnd();
  for (let length = 0; length < whole.length - 'main "$@"'.length + 1; length += 97) await s.install(whole.slice(0, length));
  await s.install(whole.slice(0, -'main "$@"'.length));
  assert.deepEqual(s.requests, []);
  assert.equal(existsSync(s.dir), false);
});
