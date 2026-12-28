#!/usr/bin/env node
// Runs the `agentboard` binary for this platform, downloading it the first time.
// Nothing here may write to stdout: it belongs to the binary (`agentboard mcp` speaks JSON-RPC on it).
import { spawn, spawnSync } from 'node:child_process';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, renameSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { constants, homedir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const TARGETS = {
  'linux-x64': 'x86_64-unknown-linux-musl',
  'linux-arm64': 'aarch64-unknown-linux-musl',
  'darwin-x64': 'x86_64-apple-darwin',
  'darwin-arm64': 'aarch64-apple-darwin',
  'win32-x64': 'x86_64-pc-windows-msvc',
};
const windows = process.platform === 'win32';
const exe = windows ? 'agentboard.exe' : 'agentboard';
const root = fileURLToPath(new URL('..', import.meta.url));
const { version } = readJson(join(root, 'package.json'));

class Failure extends Error {}

function readJson(path) {
  return JSON.parse(readFileSync(path, 'utf8'));
}

function progress(text) {
  if (process.stderr.isTTY) process.stderr.write(`agentboard: ${text}\n`);
}

async function binary() {
  if (process.env.AGENTBOARD_BINARY) return process.env.AGENTBOARD_BINARY;
  const cache = join(process.env.AGENTBOARD_HOME || join(homedir(), '.agentboard'), 'cache');
  const path = join(cache, version, exe);
  if (!existsSync(path)) await install(cache, path);
  return path;
}

async function install(cache, path) {
  const target = TARGETS[`${process.platform}-${process.arch}`];
  if (!target) {
    throw new Failure(
      `there is no ready-made binary for ${process.platform} ${process.arch}.\n` +
        'Build it with `cargo install agentboard`, or set AGENTBOARD_BINARY to an agentboard binary you already have.',
    );
  }
  const archive = `agentboard-${target}.${windows ? 'zip' : 'tar.gz'}`;
  const base = process.env.AGENTBOARD_DOWNLOAD_BASE || 'https://github.com/petroud/agentboard/releases';
  const release = `${base.replace(/\/+$/, '')}/download/v${version}`;

  const expected = await checksum(archive, release);
  progress(`downloading ${version} for ${target} (first run only)`);
  const data = await download(`${release}/${archive}`);
  const { createHash } = await import('node:crypto');
  const actual = createHash('sha256').update(data).digest('hex');
  if (actual !== expected) {
    throw new Failure(
      `the download does not match its checksum, so it was not run.\n` +
        `  ${release}/${archive}\n  expected ${expected}\n  got      ${actual}`,
    );
  }

  // Unpack next to the final place and rename: another launch sees no binary or a whole one.
  mkdirSync(cache, { recursive: true, mode: 0o700 });
  const temp = mkdtempSync(join(cache, '.tmp-'));
  try {
    writeFileSync(join(temp, archive), data);
    // On Windows `tar` may be Git's GNU tar, which can't read zip. The system's own can.
    const tar = windows ? join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'tar.exe') : 'tar';
    const unpacked = spawnSync(tar, ['-xf', archive, exe], { cwd: temp, encoding: 'utf8' });
    if (unpacked.status !== 0) {
      throw new Failure(`could not unpack ${archive}: ${unpacked.error?.message || unpacked.stderr.trim()}`);
    }
    chmodSync(join(temp, exe), 0o755);
    mkdirSync(join(cache, version), { recursive: true });
    try {
      renameSync(join(temp, exe), path);
    } catch (error) {
      // Windows refuses to replace a running program: another launch was first, use its copy.
      if (!existsSync(path)) throw error;
    }
  } finally {
    rmSync(temp, { recursive: true, force: true });
  }
  removeOld(cache);
}

/** The archive's SHA-256, from the list the release workflow puts into the npm package. */
async function checksum(archive, release) {
  const list = join(root, 'checksums.json');
  let found;
  if (existsSync(list)) {
    const known = readJson(list);
    if (known.version === version) found = known.files?.[archive];
  } else if (existsSync(join(root, '..', 'Cargo.toml'))) {
    process.stderr.write(`agentboard: running from a git checkout, so the checksum comes from the release itself (${release}/SHA256SUMS)\n`);
    const line = (await download(`${release}/SHA256SUMS`)).toString().split('\n').find((l) => l.trim().endsWith(` ${archive}`));
    found = line?.split(' ')[0];
  }
  if (!/^[0-9a-f]{64}$/.test(found ?? '')) {
    throw new Failure(`no checksum is known for ${archive} ${version}, so it was not downloaded.\nReinstall agentboard, or report this at https://github.com/petroud/agentboard/issues`);
  }
  return found;
}

async function download(url, redirects = 5) {
  const secure = url.startsWith('https:');
  const { Agent, get } = await import(secure ? 'node:https' : 'node:http');
  // `proxyEnv` makes Node honour HTTPS_PROXY and NO_PROXY; versions before 22.21 and 24.5 ignore it.
  const agent = new Agent({ proxyEnv: process.env });
  return new Promise((resolve, reject) => {
    const fail = (why) => {
      const proxy = (process.env.HTTPS_PROXY || process.env.https_proxy) && !proxySupported();
      reject(
        new Failure(
          `could not download ${url}: ${why}` +
            (proxy ? `\nHTTPS_PROXY is set, but Node ${process.versions.node} can't use it. Use Node 24 or later, or install.sh.` : ''),
        ),
      );
    };
    const request = get(url, { agent, timeout: 30_000 }, (response) => {
      const { statusCode, headers } = response;
      if (statusCode >= 300 && statusCode < 400 && headers.location) {
        response.resume();
        const next = new URL(headers.location, url).href;
        if (redirects === 0) return fail('too many redirects');
        if (secure && !next.startsWith('https:')) return fail('it redirects to an insecure address');
        return resolve(download(next, redirects - 1));
      }
      if (statusCode !== 200) {
        response.resume();
        return fail(`the server answered ${statusCode}`);
      }
      const chunks = [];
      response.on('data', (chunk) => chunks.push(chunk));
      response.on('end', () => (response.complete ? resolve(Buffer.concat(chunks)) : fail('the connection was cut')));
      response.on('error', (error) => fail(error.message));
    });
    request.on('timeout', () => request.destroy(new Error('no answer for 30 seconds')));
    request.on('error', (error) => fail(error.message || error.code));
  });
}

function proxySupported() {
  const [major, minor] = process.versions.node.split('.').map(Number);
  return major > 24 || (major === 24 && minor >= 5) || (major === 22 && minor >= 21);
}

/** Removes versions older than this one, and what a killed download left behind. */
function removeOld(cache) {
  for (const name of readdirSync(cache)) {
    const path = join(cache, name);
    try {
      const old = name.startsWith('.tmp-')
        ? Date.now() - statSync(path).mtimeMs > 3600_000
        : /^\d+\.\d+\.\d+/.test(name) && name.localeCompare(version, 'en', { numeric: true }) < 0;
      if (old) rmSync(path, { recursive: true, force: true });
    } catch {
      // In use (Windows) or already removed by another launch.
    }
  }
}

function run(path) {
  const child = spawn(path, process.argv.slice(2), { stdio: 'inherit' });
  const forwarded = ['SIGINT', 'SIGTERM', 'SIGHUP'];
  for (const signal of forwarded) {
    process.on(signal, () => {
      // Ctrl-C in a terminal reaches the binary directly; a second one could mean "quit now" to it.
      if (signal === 'SIGINT' && process.stdin.isTTY) return;
      child.kill(signal);
    });
  }
  child.on('error', (error) => die(`could not start ${path}: ${error.message}`));
  child.on('exit', (code, signal) => {
    if (!signal) process.exit(code);
    if (!windows && forwarded.includes(signal)) {
      process.removeAllListeners(signal);
      process.kill(process.pid, signal);
    }
    process.exit(128 + (constants.signals[signal] ?? 0));
  });
}

function die(message) {
  process.stderr.write(`agentboard: ${message}\n`);
  process.exit(1);
}

try {
  run(await binary());
} catch (error) {
  if (error instanceof Failure || error.code) die(error.message);
  throw error;
}
