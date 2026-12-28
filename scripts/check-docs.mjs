#!/usr/bin/env node
// Checks the Markdown files: every relative link and picture leads to a file in the repository, every
// #anchor to a heading, and docs/README.md lists every page of docs/. It opens no web address.
//   node scripts/check-docs.mjs
import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { dirname, join, normalize, relative } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('..', import.meta.url));
process.chdir(root);
const files = execFileSync('git', ['ls-files', '--cached', '--others', '--exclude-standard'], { encoding: 'utf8' }).split('\n').filter(existsSync);
const pages = files.filter((file) => file.endsWith('.md'));
const problems = [];

/** The page without code, where nothing is a link. */
const prose = (file) => readFileSync(file, 'utf8').replace(/^( *)(```|~~~)[^]*?^\1\2.*$/gm, '').replace(/`[^`\n]*`/g, (code) => code.replace(/[[\]()<>]/g, ' '));

/** The anchors GitHub gives the headings of a page, and those set by hand. */
const anchors = new Map();
function anchorsOf(file) {
  if (!anchors.has(file)) {
    const text = readFileSync(file, 'utf8').replace(/^( *)(```|~~~)[^]*?^\1\2.*$/gm, '');
    const found = new Set([...text.matchAll(/\b(?:id|name)="([^"]+)"/g)].map((m) => m[1]));
    const seen = new Map();
    for (const [, heading] of text.matchAll(/^#{1,6} +(.+?) *#*$/gm)) {
      const words = heading.replace(/\[([^\]]*)\]\([^)]*\)/g, '$1').replace(/[`*]/g, '');
      const slug = words.toLowerCase().replace(/[^\p{L}\p{N}\p{M}_ -]/gu, '').replace(/ /g, '-');
      const n = seen.get(slug) ?? 0;
      seen.set(slug, n + 1);
      found.add(n ? `${slug}-${n}` : slug);
    }
    anchors.set(file, found);
  }
  return anchors.get(file);
}

const linked = new Map(pages.map((page) => [page, new Set()]));
for (const page of pages) {
  const text = prose(page);
  const targets = [
    ...[...text.matchAll(/\]\(\s*<?([^)\s>]+)>?(?:\s+"[^"]*")?\s*\)/g)].map((m) => m[1]),
    ...[...text.matchAll(/^\[[^\]]+\]:\s*<?(\S+?)>?\s*$/gm)].map((m) => m[1]),
    ...[...text.matchAll(/\b(?:href|src|srcset)="([^"\s]+)"/g)].map((m) => m[1]),
  ];
  for (const target of targets) {
    if (/^[a-z][a-z+.-]*:/i.test(target)) continue;
    const [path, anchor] = target.split('#');
    const file = path ? normalize(join(dirname(page), decodeURIComponent(path))) : page;
    if (file.startsWith('..') || !existsSync(file)) problems.push(`${page}: ${target} leads nowhere`);
    else if (!files.some((f) => f === file || f.startsWith(`${relative('.', file)}/`))) problems.push(`${page}: ${target} is not in the repository`);
    else if (anchor && file.endsWith('.md') && !anchorsOf(file).has(anchor)) problems.push(`${page}: ${path} has no heading #${anchor}`);
    linked.get(page).add(file);
  }
}

const index = 'docs/README.md';
if (existsSync(index)) {
  for (const page of pages.filter((p) => dirname(p) === 'docs' && p !== index)) {
    if (!linked.get(index).has(page)) problems.push(`${index} does not list ${page}`);
  }
}

if (problems.length) {
  console.error(problems.join('\n'));
  process.exit(1);
}
console.log(`${pages.length} pages: every link leads somewhere`);
