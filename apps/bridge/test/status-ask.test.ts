// @vitest-environment happy-dom
// Copyright (c) 2026 Pagos Cube LLC
// SPDX-License-Identifier: Apache-2.0 OR MIT
// Issue #165: with `BRIDGE_STATUS_URL` set, a lookup reaches bezent's status route only when the user clicks
// "Ask bezent" (never as part of reading the chain, and never from a `#status=` link), and the footer says so.

import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { connect, deposit, readContract, type Session } from '../src/evm/deposit';
import type { Hex } from '../src/lib/bytes';
import { initStatus } from '../src/ui/status';
import { mockWallet, network } from './mock-wallet';

const kreivo = vi.hoisted(() => ({ redemption: undefined as unknown }));
vi.mock('../src/kreivo/redeem', async (original) => ({
  ...(await original<typeof import('../src/kreivo/redeem')>()),
  mintReferenceUsed: async () => false,
  readRedemption: async () => kreivo.redemption,
}));

const ALICE: Hex = '0xd43593c715fdd31c61141abd04a99fd6822c8558854ccde39a5684e7a56da27d';
const ROUTE = 'https://status.example/api';
const html = readFileSync(resolve(process.cwd(), 'index.html'), 'utf8');
const FOOTER = html.slice(html.indexOf('<footer'), html.indexOf('</footer>'));

const rows = () => {
  const out: Record<string, string> = {};
  for (const dt of document.getElementById('status-result')!.querySelectorAll('dt')) out[dt.textContent!] = dt.nextElementSibling!.textContent!;
  return out;
};
const askRow = () => document.getElementById('status-ask-row') as HTMLElement;
const click = () => document.getElementById('status-ask')!.dispatchEvent(new Event('click'));
const flush = () => new Promise((r) => setTimeout(r, 0));

const fetcher = vi.fn(async () => new Response(JSON.stringify({ state: 'Source-Final', conditions: ['CND-DepositWindow'], coordinates: [] }), { status: 200 }));

async function page(route: string | null) {
  document.body.innerHTML = html.slice(html.indexOf('<body>') + 6, html.indexOf('<script'));
  const w = mockWallet({ finalized: 100 });
  const s = await connect(w.provider, network, 5);
  const status = initStatus({ network: () => network, kreivo: () => ({ client: {}, api: {}, close: () => undefined }) as never, session: () => s, route });
  return { s, status };
}
const deposited = async (s: Session) => deposit(s, await readContract(s), { amount: 2_500_000n, recipient: ALICE }, () => undefined);

beforeEach(() => {
  fetcher.mockClear();
  vi.stubGlobal('fetch', fetcher);
});
afterEach(() => vi.unstubAllGlobals());

describe('Ask bezent (issue #165)', () => {
  it('a deposit lookup reads the chain and sends nothing; the click sends the coordinate once', async () => {
    const { s, status } = await page(ROUTE);
    const res = await deposited(s);
    await status.deposit(res.hash, '41');
    expect(fetcher).not.toHaveBeenCalled();
    expect(rows()['bezent’s status route']).toMatch(/^not asked: “Ask bezent” sends this arrival’s coordinate .* to https:\/\/status\.example$/);
    expect(askRow().hidden).toBe(false);
    expect(document.getElementById('status-ask-note')!.textContent).toContain('Nothing is sent until you click.');
    click();
    click(); // a second click while the first is in flight sends nothing more
    await flush();
    expect(fetcher).toHaveBeenCalledTimes(1);
    expect(String((fetcher.mock.calls[0] as unknown[])[0])).toMatch(/^https:\/\/status\.example\/api\/v0\/public\/deposits\/by-coordinate\?/);
    expect(rows()['bezent reports (not checked by this page)']).toBe('Source-Final');
    expect(rows()['Conditions']).toBe('CND-DepositWindow');
    expect(rows()['bezent’s status route']).toBeUndefined();
    expect(askRow().hidden).toBe(true);
  });

  it('a #status= link fills the form and reads the chain, and sends nothing to bezent', async () => {
    const { s, status } = await page(ROUTE);
    const res = await deposited(s);
    status.follow(`#status=deposit&tx=${res.hash}&log=41`);
    await vi.waitFor(() => expect(rows()['State (from chain data)']).toBeDefined());
    expect(fetcher).not.toHaveBeenCalled();
    expect(askRow().hidden).toBe(false);
    status.follow(`#status=withdrawal&redeemer=HNZata7iMYWmk5RvZRTiAsSDhV8366zq2YGb3tLH5Upf74F&reference=0x${'ab'.repeat(32)}`);
    await flush();
    expect(fetcher).not.toHaveBeenCalled();
  });

  it('a withdrawal lookup asks only on the click, with the redeemer and the reference', async () => {
    kreivo.redemption = undefined;
    const { status } = await page(ROUTE);
    await status.withdrawal('HNZata7iMYWmk5RvZRTiAsSDhV8366zq2YGb3tLH5Upf74F', `0x${'ab'.repeat(32)}`);
    expect(fetcher).not.toHaveBeenCalled();
    expect(rows()['bezent’s status route']).toMatch(/redeemer and reference/);
    click();
    await flush();
    const url = new URL(String((fetcher.mock.calls[0] as unknown[])[0]));
    expect(url.pathname).toBe('/api/v0/public/withdrawals/by-redemption');
    expect(url.searchParams.get('reference')).toBe(`0x${'ab'.repeat(32)}`);
  });

  it('a new lookup withdraws the offer of the old one', async () => {
    const { s, status } = await page(ROUTE);
    const res = await deposited(s);
    await status.deposit(res.hash, '41');
    expect(askRow().hidden).toBe(false);
    await status.deposit('not a hash', '');
    expect(askRow().hidden).toBe(true);
    click();
    await flush();
    expect(fetcher).not.toHaveBeenCalled();
  });

  it('the footer says lookups go to bezent when a route is built in, and keeps "No server" when not', async () => {
    document.body.innerHTML = FOOTER.replace('<footer', '<footer') + '</footer>';
    expect(document.getElementById('footer-note')!.textContent).toContain('No server, no analytics');
    await page(null);
    expect(document.getElementById('footer-note')!.textContent).toContain('No server, no analytics');
    expect(askRow().hidden).toBe(true);
    await page(ROUTE);
    const text = document.getElementById('footer-note')!.textContent!;
    expect(text).not.toContain('No server');
    expect(text).toContain('“Ask bezent”');
    expect(text).toContain('https://status.example');
    expect(text).toContain('only when you click it');
  });
});
