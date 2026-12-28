#!/usr/bin/env node
// Adds the files that only a release needs to npm/: checksums.json, which it makes from SHA256SUMS, and LICENSE.
//   node scripts/prepare-npm.mjs path/to/SHA256SUMS
//   node scripts/prepare-npm.mjs --check      (npm runs this before it publishes)
import { copyFileSync, readFileSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const here = (path) => fileURLToPath(new URL(`../${path}`, import.meta.url));
const { version } = JSON.parse(readFileSync(here('npm/package.json'), 'utf8'));
const archives = [
  'agentboard-x86_64-unknown-linux-musl.tar.gz',
  'agentboard-aarch64-unknown-linux-musl.tar.gz',
  'agentboard-x86_64-apple-darwin.tar.gz',
  'agentboard-aarch64-apple-darwin.tar.gz',
  'agentboard-x86_64-pc-windows-msvc.zip',
];
const output = here('npm/checksums.json');

function check(list) {
  if (list.version !== version) throw `checksums.json is for ${list.version}, the package is ${version}`;
  const missing = archives.filter((name) => !/^[0-9a-f]{64}$/.test(list.files[name] ?? ''));
  if (missing.length) throw `no checksum for ${missing.join(', ')}`;
}

try {
  const source = process.argv[2];
  if (!source) throw 'usage: prepare-npm.mjs SHA256SUMS | --check';
  if (source === '--check') {
    check(JSON.parse(readFileSync(output, 'utf8')));
  } else {
    const lines = readFileSync(source, 'utf8').trim().split('\n').map((line) => line.split(/ [ *]/));
    const files = Object.fromEntries(lines.map(([hash, name]) => [name, hash]));
    const list = { version, files: Object.fromEntries(archives.map((name) => [name, files[name]])) };
    check(list);
    writeFileSync(output, `${JSON.stringify(list, null, 2)}\n`);
    copyFileSync(here('LICENSE'), here('npm/LICENSE'));
    console.log(`npm/checksums.json and npm/LICENSE are ready for ${version}`);
  }
} catch (error) {
  console.error(`prepare-npm: ${error.message ?? error}`);
  process.exit(1);
}
