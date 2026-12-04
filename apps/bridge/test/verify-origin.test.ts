// Copyright (c) 2026 Pagos Cube LLC
// SPDX-License-Identifier: Apache-2.0 OR MIT
// scripts/verify-origin.mjs: the post-deploy check that the live origin serves the build's files (issue #164).
import { createHash } from 'node:crypto';
import { describe, expect, it } from 'vitest';
// @ts-expect-error: a plain .mjs script, with no type declarations
import { parseHeaders, parseSums, verifyOrigin } from '../scripts/verify-origin.mjs';

const sha = (s: string) => createHash('sha256').update(s).digest('hex');
const files: Record<string, string> = { 'index.html': '<html>', 'assets/app.js': 'console.log(1)', _headers: '/*\n  X-A: 1\n' };
const list = Object.entries(files)
  .map(([p, c]) => `${sha(c)}  ${p}\n`)
  .join('');
const sums = `${list}bundle ${sha(list)}\n`;
const headers = '/*\n  X-A: 1\n  X-B: two words\n';

/** An origin serving `served` (path → body) at the paths a browser asks for; anything else is a 404. */
function origin(served: Record<string, string>, h: Record<string, string> = { 'X-A': '1', 'X-B': 'two words' }): typeof fetch {
  return (async (input: URL | string) => {
    const path = new URL(String(input)).pathname;
    const body = served[path];
    if (body === undefined) return new Response('nope', { status: 404, headers: h });
    return new Response(body, { status: 200, headers: h });
  }) as typeof fetch;
}
const good: Record<string, string> = { '/': '<html>', '/assets/app.js': 'console.log(1)' };

describe('verify-origin (issue #164)', () => {
  it('passes when every file is served byte for byte and the headers match', async () => {
    expect(await verifyOrigin({ origin: 'https://x.example', sums, headers, fetchFn: origin(good) })).toEqual([]);
  });
  it('names a file whose bytes differ', async () => {
    const p = await verifyOrigin({ origin: 'https://x.example', sums, fetchFn: origin({ ...good, '/assets/app.js': 'evil()' }) });
    expect(p).toHaveLength(1);
    expect(p[0]).toContain('assets/app.js');
  });
  it('names a file the origin does not serve, and a redirect', async () => {
    const missing = await verifyOrigin({ origin: 'https://x.example', sums, fetchFn: origin({ '/': '<html>' }) });
    expect(missing.join()).toContain('assets/app.js: HTTP 404');
    const redirect = (async (u: URL | string) =>
      new URL(String(u)).pathname === '/assets/app.js'
        ? new Response(null, { status: 302, headers: { location: '/x' } })
        : origin(good)(u)) as typeof fetch;
    expect((await verifyOrigin({ origin: 'https://x.example', sums, fetchFn: redirect })).join()).toContain('HTTP 302');
  });
  it('names a header that is missing or differs, and a path outside the build that is served', async () => {
    const p = await verifyOrigin({ origin: 'https://x.example', sums, headers, fetchFn: origin(good, { 'X-A': '2' }) });
    expect(p.join('\n')).toContain('header X-A');
    expect(p.join('\n')).toContain('header X-B');
    const all = (async () => new Response('hi', { status: 200 })) as typeof fetch;
    expect((await verifyOrigin({ origin: 'https://x.example', sums, fetchFn: all })).join()).toContain('wanted 404');
  });
  it('refuses a list that does not hash to its bundle line, and a plain-http origin', async () => {
    expect(() => parseSums(sums.replace(sha('<html>'), sha('x')))).toThrow(/bundle/);
    expect(() => parseSums(`${sha('a')}  ../etc/passwd\nbundle ${sha(`${sha('a')}  ../etc/passwd\n`)}\n`)).toThrow(/outside/);
    await expect(verifyOrigin({ origin: 'http://x.example', sums, fetchFn: origin(good) })).rejects.toThrow(/https only/);
  });
  it('reads the headers set for every path', () => {
    expect(parseHeaders('/*\n  X-A: 1\n  Content-Security-Policy: a; b\n/other\n  X-C: 3\n')).toEqual([
      ['X-A', '1'],
      ['Content-Security-Policy', 'a; b'],
    ]);
  });
});
