// Copyright (c) 2026 Pagos Cube LLC
// SPDX-License-Identifier: Apache-2.0 OR MIT
// Post-deploy check: what the live origin serves is what CI built. Fetches every file of the build from the
// origin and compares its SHA-256 with the build's list (`dist.SHA256SUMS`, written by scripts/hash.mjs), and
// compares the response headers with the build's `_headers` file (which the host consumes, so it is not served).
// Exits non-zero on any difference, any file the origin does not serve, and any redirect.
//
//   node scripts/verify-origin.mjs https://<origin> [dist.SHA256SUMS] [dist/_headers]
//
// Run it after a release deploy, with the list from the CI run that built the deployed dist/ (never against an
// origin you do not mean to check). It only reads. The origin can serve a file the list does not name; this check
// cannot enumerate those, so it also asks for one path the build does not contain and wants a 404.

import { createHash } from 'node:crypto';
import { existsSync, readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

const sha = (b) => createHash('sha256').update(b).digest('hex');

/** The list's files, and whether its last line (the bundle's hash) matches its own lines. */
export function parseSums(text) {
  const lines = text.split('\n').filter((l) => l !== '');
  const last = lines.pop() ?? '';
  const bundle = /^bundle ([0-9a-f]{64})$/.exec(last);
  if (!bundle) throw new Error('the list does not end in a `bundle <sha256>` line');
  const files = lines.map((l) => {
    const m = /^([0-9a-f]{64}) {2}(\S.*)$/.exec(l);
    if (!m) throw new Error(`not a sha256sum line: ${l}`);
    if (m[2].startsWith('/') || m[2].split('/').includes('..')) throw new Error(`path outside the build: ${m[2]}`);
    return { hash: m[1], path: m[2] };
  });
  if (files.length === 0) throw new Error('the list names no file');
  const own = sha(files.map((f) => `${f.hash}  ${f.path}\n`).join(''));
  if (own !== bundle[1]) throw new Error(`the list's bundle line (${bundle[1]}) is not the hash of its own lines (${own})`);
  return { files, bundle: bundle[1] };
}

/** The headers a `_headers` file sets for every path (`/*`), as [name, value]. */
export function parseHeaders(text) {
  const out = [];
  let inAll = false;
  for (const raw of text.split('\n')) {
    if (raw.trim() === '') continue;
    if (!/^\s/.test(raw)) {
      inAll = raw.trim() === '/*';
      continue;
    }
    if (!inAll) continue;
    const i = raw.indexOf(':');
    if (i < 0) throw new Error(`not a header line: ${raw}`);
    out.push([raw.slice(0, i).trim(), raw.slice(i + 1).trim()]);
  }
  return out;
}

/**
 * @param {{ origin: string, sums: string, headers?: string, fetchFn?: typeof fetch }} o
 * @returns {Promise<string[]>} the problems found; empty means the origin serves exactly the list's files
 */
export async function verifyOrigin({ origin, sums, headers, fetchFn = fetch }) {
  const base = new URL(origin);
  if (base.protocol !== 'https:' && !/^(127\.0\.0\.1|localhost|\[::1\])$/.test(base.hostname)) {
    throw new Error(`${origin}: https only (a loopback http URL is fine for a rehearsal)`);
  }
  const { files } = parseSums(sums);
  const problems = [];
  const get = (path) => fetchFn(new URL(path, base.origin + '/'), { redirect: 'manual', cache: 'no-store' });
  let rootHeaders = null;
  for (const f of files) {
    // `_headers` is the host's configuration, not a served file: its effect is checked below.
    if (f.path === '_headers') continue;
    // The host serves index.html at the directory, and redirects the file's own name there.
    const url = f.path === 'index.html' ? '/' : '/' + f.path.split('/').map(encodeURIComponent).join('/');
    let res;
    try {
      res = await get(url);
    } catch (e) {
      problems.push(`${f.path}: ${e instanceof Error ? e.message : e}`);
      continue;
    }
    if (f.path === 'index.html') rootHeaders = res.headers;
    if (res.status !== 200) {
      problems.push(`${f.path}: HTTP ${res.status} (wanted 200, with no redirect)`);
      continue;
    }
    const got = sha(Buffer.from(await res.arrayBuffer()));
    if (got !== f.hash) problems.push(`${f.path}: served ${got}, built ${f.hash}`);
  }
  if (headers !== undefined) {
    const wanted = parseHeaders(headers);
    if (rootHeaders === null) problems.push('_headers: the page was not fetched, so its headers were not compared');
    else {
      for (const [name, value] of wanted) {
        const got = rootHeaders.get(name);
        if (got !== value) problems.push(`header ${name}: served ${JSON.stringify(got)}, built ${JSON.stringify(value)}`);
      }
    }
  }
  // A path the build does not contain must not be served (assets-only Worker: no fallback page for it).
  const stray = `/.well-known/not-in-the-build-${sha(sums).slice(0, 12)}`;
  try {
    const res = await get(stray);
    if (res.status !== 404) problems.push(`${stray}: HTTP ${res.status} (wanted 404)`);
  } catch (e) {
    problems.push(`${stray}: ${e instanceof Error ? e.message : e}`);
  }
  return problems;
}

async function main() {
  const [origin, sumsPath = 'dist.SHA256SUMS', headersPath = 'dist/_headers'] = process.argv.slice(2);
  if (!origin) {
    console.error('usage: node scripts/verify-origin.mjs https://<origin> [dist.SHA256SUMS] [dist/_headers]');
    process.exit(2);
  }
  const sums = readFileSync(sumsPath, 'utf8');
  const headers = existsSync(headersPath) ? readFileSync(headersPath, 'utf8') : undefined;
  if (headers === undefined) console.error(`${headersPath}: not found, so the response headers are not compared`);
  const problems = await verifyOrigin({ origin, sums, headers });
  const n = parseSums(sums).files.length;
  if (problems.length > 0) {
    for (const p of problems) console.error(`MISMATCH ${p}`);
    console.error(`${origin} does NOT serve the build in ${sumsPath} (${problems.length} problem(s))`);
    process.exit(1);
  }
  console.log(`${origin} serves the ${n} files of ${sumsPath}, byte for byte`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((e) => {
    console.error(e instanceof Error ? e.message : e);
    process.exit(1);
  });
}
