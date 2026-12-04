// Copyright (c) 2026 Pagos Cube LLC
// SPDX-License-Identifier: Apache-2.0 OR MIT
// The public status route (F-018, T-018-10; REQ-ST-8, amendment 0029 Open 8): bezent's own answer for a directed
// deposit, by its arrival's coordinate, and for a withdrawal, by its redemption's on-chain reference. Its URL is a
// build setting (`BRIDGE_STATUS_URL`), unset by default, and the status page reads chain data alone without it. When
// it is set, its answer is shown beside the chain's, as what bezent reports: state, named conditions and coordinates.
// It is never taken as an outcome (guardrail 3, REQ-RQ-7); a coordinate it names on the origin network is only a
// pointer the page reads and checks itself.
//
// The paths, query parameters and fields are the route's (`services/ingress/src/public.rs`): a deposit by `network`,
// `block_number`, `block_hash`, `position_kind` and `position_index` (the block number is part of the coordinate the
// bridge reference is derived from); a withdrawal by `redeemer` and `reference`. The answer also carries `kind`,
// `bridge_reference` and `transfers`, which this page does not read; a field the answer does not carry is shown as
// absent, and anything else in it is ignored.

import type { Hex } from '../lib/bytes';
import { withTimeout } from '../lib/timeout';

/** What the page shows for any value of the route's answer that it does not recognise. */
export const UNRECOGNISED = 'unrecognised';
type Checked<T> = T | typeof UNRECOGNISED;

/** The transfer states of SPEC §5.4. */
export const ROUTE_STATES: readonly string[] = [
  'Received',
  'Refused',
  'Accepted',
  'Source-Final',
  'Delivering',
  'Delivered',
  'Completed',
  'Refunding',
  'Refunded',
  'Expired',
  'Withdrawn',
  'Needs-Review',
];

/** The named conditions of SPEC §10 (`CND-AwaitingInstruction`, withdrawn by amendment 0007, is not one). */
export const ROUTE_CONDITIONS: readonly string[] = [
  'CND-Unassociated',
  'CND-ReserveShort',
  'CND-FeeShort',
  'CND-MintWindow',
  'CND-DestinationRefused',
  'CND-AmountMismatch',
  'CND-Withdrawn',
  'CND-Paused',
  'CND-AwaitingConversion',
  'CND-CutOff',
  'CND-PayoutWindow',
  'CND-DepositWindow',
  'CND-DepositCapacity',
  'CND-TokenUpgraded',
];

/** The coordinate roles the route names (`services/ingress/src/public.rs`, `names`). */
export const ROUTE_ROLES: readonly string[] = ['arrival', 'mint', 'return', 'redemption', 'payout', 'refund mint', 'refund'];

/** The most the page reads of an answer: its bytes, its conditions and its coordinates. */
export const ROUTE_MAX_BYTES = 64 * 1024;
const MAX_CONDITIONS = ROUTE_CONDITIONS.length;
const MAX_COORDINATES = 8;

export interface RouteCoordinate {
  network: Checked<string>;
  role?: Checked<string>;
  tx_hash?: Checked<string>;
  block_number?: Checked<string | number>;
  block_hash?: Checked<string>;
  position_kind?: Checked<string>;
  position_index?: Checked<number>;
  final?: Checked<boolean>;
}

export interface RouteAnswer {
  /** One of SPEC §5.4's states, or `unrecognised`. */
  state: string;
  /** Names from SPEC §10, or `unrecognised` (once for all the others). */
  conditions: string[];
  coordinates: RouteCoordinate[];
  /** The time of the last change, as the route writes it, or `unrecognised`. */
  updated_at?: string;
}

export type RouteResult = { kind: 'unset' } | { kind: 'not-found' } | { kind: 'answer'; answer: RouteAnswer } | { kind: 'error'; reason: string };

const HEX32 = /^0x[0-9a-fA-F]{64}$/;
const NETWORK = /^[a-z0-9][a-z0-9_-]{0,31}$/;
const POSITION_KIND = /^[a-z_]{1,16}$/;
const DECIMAL = /^[0-9]{1,20}$/;
const TIME = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d{1,9})?(Z|[+-]\d{2}:\d{2})$/;

/** Each value is checked against what it can be; a value that is not shown as `unrecognised`, never as written. */
const check = {
  network: (v: unknown): Checked<string> => (typeof v === 'string' && NETWORK.test(v) ? v : UNRECOGNISED),
  role: (v: unknown): Checked<string> => (typeof v === 'string' && ROUTE_ROLES.includes(v) ? v : UNRECOGNISED),
  hash: (v: unknown): Checked<string> => (typeof v === 'string' && HEX32.test(v) ? v.toLowerCase() : UNRECOGNISED),
  positionKind: (v: unknown): Checked<string> => (typeof v === 'string' && POSITION_KIND.test(v) ? v : UNRECOGNISED),
  blockNumber: (v: unknown): Checked<string | number> =>
    typeof v === 'number' && Number.isSafeInteger(v) && v >= 0 ? v : typeof v === 'string' && DECIMAL.test(v) ? v : UNRECOGNISED,
  positionIndex: (v: unknown): Checked<number> => (typeof v === 'number' && Number.isInteger(v) && v >= 0 && v <= 0xffff_ffff ? v : UNRECOGNISED),
  final: (v: unknown): Checked<boolean> => (typeof v === 'boolean' ? v : UNRECOGNISED),
  time: (v: unknown): string => (typeof v === 'string' && v.length <= 40 && TIME.test(v) && !Number.isNaN(Date.parse(v)) ? v : UNRECOGNISED),
};

/** Reads only what REQ-ST-8 lets the route say, and drops everything else. Nothing the route writes is shown as
 * written unless it is one of the values the page knows (a state, a condition, a role) or has the shape its field
 * can have (a hash, a number, a time): the answer comes from an origin the page does not control. */
export function parseAnswer(json: unknown): RouteAnswer {
  if (!json || typeof json !== 'object') throw new Error('not an object');
  const o = json as Record<string, unknown>;
  if (typeof o.state !== 'string' || o.state === '') throw new Error('no state');
  const state = ROUTE_STATES.includes(o.state) ? o.state : UNRECOGNISED;
  const conditions: string[] = [];
  if (Array.isArray(o.conditions)) {
    for (const c of o.conditions.slice(0, MAX_CONDITIONS * 2)) {
      if (typeof c !== 'string') continue;
      const name = ROUTE_CONDITIONS.includes(c) ? c : UNRECOGNISED;
      if (!conditions.includes(name) && conditions.length < MAX_CONDITIONS) conditions.push(name);
    }
  }
  const coordinates: RouteCoordinate[] = Array.isArray(o.coordinates)
    ? o.coordinates
        .slice(0, MAX_COORDINATES)
        .filter((c): c is Record<string, unknown> => !!c && typeof c === 'object' && 'network' in c)
        .map((c) => {
          const out: RouteCoordinate = { network: check.network(c.network) };
          if (c.role !== undefined) out.role = check.role(c.role);
          if (c.tx_hash !== undefined) out.tx_hash = check.hash(c.tx_hash);
          if (c.block_hash !== undefined) out.block_hash = check.hash(c.block_hash);
          if (c.position_kind !== undefined && c.position_kind !== null) out.position_kind = check.positionKind(c.position_kind);
          if (c.block_number !== undefined) out.block_number = check.blockNumber(c.block_number);
          if (c.position_index !== undefined && c.position_index !== null) out.position_index = check.positionIndex(c.position_index);
          if (c.final !== undefined) out.final = check.final(c.final);
          return out;
        })
    : [];
  return { state, conditions, coordinates, ...(o.updated_at !== undefined ? { updated_at: check.time(o.updated_at) } : {}) };
}

export const ROUTE_TIMEOUT_MS = 15_000;

async function ask(base: string | null, path: string, query: Record<string, string>, fetcher: typeof fetch): Promise<RouteResult> {
  if (!base) return { kind: 'unset' };
  const url = new URL(`${base}${path}`);
  for (const [k, v] of Object.entries(query)) url.searchParams.set(k, v);
  try {
    const res = await withTimeout(ROUTE_TIMEOUT_MS, `the status route did not answer within ${ROUTE_TIMEOUT_MS / 1000} s`, (signal) =>
      fetcher(url, { signal, credentials: 'omit', referrerPolicy: 'no-referrer', cache: 'no-store', headers: { accept: 'application/json' } }),
    );
    if (res.status === 404) return { kind: 'not-found' };
    if (!res.ok) return { kind: 'error', reason: `the status route answered ${res.status}` };
    // Read as text, so an answer larger than the page reads is refused before it is parsed.
    const text = await res.text();
    if (text.length > ROUTE_MAX_BYTES) return { kind: 'error', reason: 'the status route’s answer is larger than the page reads' };
    return { kind: 'answer', answer: parseAnswer(JSON.parse(text)) };
  } catch (e) {
    return { kind: 'error', reason: (e as Error).message };
  }
}

/** bezent's answer for the directed deposit at the coordinate. */
export function depositByCoordinate(
  base: string | null,
  c: { network: string; blockNumber: bigint; blockHash: Hex; positionKind: string; positionIndex: number },
  fetcher: typeof fetch = fetch,
) {
  return ask(base, '/v0/public/deposits/by-coordinate', {
    network: c.network,
    block_number: c.blockNumber.toString(),
    block_hash: c.blockHash,
    position_kind: c.positionKind,
    position_index: String(c.positionIndex),
  }, fetcher);
}

/** bezent's answer for the withdrawal of the redemption (`redeemer`, `reference`). */
export function withdrawalByRedemption(base: string | null, redeemer: string, reference: Hex, fetcher: typeof fetch = fetch) {
  return ask(base, '/v0/public/withdrawals/by-redemption', { redeemer, reference }, fetcher);
}
