// Copyright (c) 2026 Pagos Cube LLC
// SPDX-License-Identifier: GPL-3.0-or-later
//! What the endpoint reads from and writes to the store besides observations: the network's
//! watermark and gaps (`REQ-OB-3`, `AC-D2.3`), the other tokens' ranges and gaps, apart from the
//! watermark, with each gap's tries, the tokens ever admitted and its read anomalies (migration 0152),
//! and the final heads it reads under (`REQ-OB-2`, `INV-16`). Every write is append-only (`F-007`'s
//! tables, migration 0018; `final_heads`, 0014).

use std::collections::HashSet;

use sqlx::{PgConnection, PgPool};

use crate::rpc::Header;

/// `0x` hex.
pub fn hex0x(b: &[u8]) -> String {
    format!("0x{}", hex::encode(b))
}

/// A block number as the store keeps it.
pub fn i64_of(n: u64) -> Result<i64, sqlx::Error> {
    i64::try_from(n).map_err(|e| sqlx::Error::Encode(Box::new(e)))
}

/// The network's watermark: the highest block up to which every block was read.
pub async fn watermark(pool: &PgPool, network: &str) -> Result<Option<u64>, sqlx::Error> {
    let w: Option<i64> =
        sqlx::query_scalar("SELECT watermark FROM observation_watermarks WHERE network = $1")
            .bind(network)
            .fetch_optional(pool)
            .await?;
    Ok(w.and_then(|w| u64::try_from(w).ok()))
}

/// What recording a final head found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Head {
    /// It is recorded (now, or earlier with the same hash).
    Recorded,
    /// The store holds another hash at that height: a network that finalised two blocks at one
    /// height, or providers that lied together. Nothing may be decided on it.
    Conflict(Vec<u8>),
}

/// Records `head` as a final head of `network` (`final_heads`, one hash per height), in `conn`.
pub async fn final_head(
    conn: &mut PgConnection,
    network: &str,
    head: &Header,
) -> Result<Head, sqlx::Error> {
    sqlx::query(
        "INSERT INTO final_heads (network, block_number, block_hash, block_time) \
         VALUES ($1, $2, $3, to_timestamp(0) + $4::bigint * interval '1 second') \
         ON CONFLICT ON CONSTRAINT final_heads_one_hash_per_height DO NOTHING",
    )
    .bind(network)
    .bind(i64_of(head.number)?)
    .bind(head.hash.as_slice())
    .bind(i64_of(head.timestamp)?)
    .execute(&mut *conn)
    .await?;
    let stored: Vec<u8> = sqlx::query_scalar(
        "SELECT block_hash FROM final_heads WHERE network = $1 AND block_number = $2",
    )
    .bind(network)
    .bind(i64_of(head.number)?)
    .fetch_one(&mut *conn)
    .await?;
    Ok(if stored == head.hash.as_slice() {
        Head::Recorded
    } else {
        Head::Conflict(stored)
    })
}

/// Whether readings are recorded at `head`, a final head of `network` with its hash (issue #42).
/// A head recorded without them (by the payout prover, which records the final head it proves
/// at and reads no balance) has none, and the follower reads them there (PR #50 review M4).
pub async fn head_read(pool: &PgPool, network: &str, head: &Header) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM reserve_readings \
                        WHERE network = $1 AND block_number = $2 AND block_hash = $3)",
    )
    .bind(network)
    .bind(i64_of(head.number)?)
    .bind(head.hash.as_slice())
    .fetch_one(pool)
    .await
}

/// Records `readings`, made at `head`, a recorded final head of `network` (issue #42). A reading
/// already recorded is not recorded again.
pub async fn record_readings(
    conn: &mut PgConnection,
    network: &str,
    head: &Header,
    readings: &[crate::reserve::Reading],
) -> Result<(), sqlx::Error> {
    for r in readings {
        sqlx::query(
            "INSERT INTO reserve_readings (network, block_number, block_hash, kind, subject, \
                 holder, amount, unknown_reason, detail) \
             VALUES ($1, $2, $3, $4, $5, $6, $7::numeric, $8, $9::text::jsonb) \
             ON CONFLICT ON CONSTRAINT reserve_readings_once DO NOTHING",
        )
        .bind(network)
        .bind(i64_of(head.number)?)
        .bind(head.hash.as_slice())
        .bind(r.kind)
        .bind(&r.subject)
        .bind(&r.holder)
        .bind(r.amount.map(|a| a.to_string()))
        .bind(&r.unknown_reason)
        .bind(r.detail.to_string())
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Records the delivery account's fee position, read at `head`, a recorded final head of
/// `network` (issue #14, `REQ-ST-6`). A reading already recorded is not recorded again.
pub async fn record_fee_position(
    conn: &mut PgConnection,
    network: &str,
    head: &Header,
    r: &crate::fee::Reading,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO fee_position_readings (network, block_number, block_hash, holder, amount, \
             unknown_reason, detail) \
         VALUES ($1, $2, $3, $4, $5::numeric, $6, $7::text::jsonb) \
         ON CONFLICT ON CONSTRAINT fee_position_readings_once DO NOTHING",
    )
    .bind(network)
    .bind(i64_of(head.number)?)
    .bind(head.hash.as_slice())
    .bind(&r.holder)
    .bind(r.amount.map(|a| a.to_string()))
    .bind(&r.unknown_reason)
    .bind(r.detail.to_string())
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Records blocks `first` to `last` as a gap under `head`, unless the same gap is already open.
pub async fn record_gap(
    pool: &PgPool,
    network: &str,
    first: u64,
    last: u64,
    head: &Header,
    reason: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO observation_ranges (network, first_block, last_block, outcome, \
           final_block_number, final_block_hash, reason) \
         SELECT $1, $2, $3, 'gap', $4, $5, $6 \
         WHERE NOT EXISTS (SELECT 1 FROM observation_gaps \
           WHERE network = $1 AND first_block = $2 AND reason = $6 AND NOT filled)",
    )
    .bind(network)
    .bind(i64_of(first)?)
    .bind(i64_of(last)?)
    .bind(i64_of(head.number)?)
    .bind(head.hash.as_slice())
    .bind(reason)
    .execute(pool)
    .await?;
    Ok(())
}

/// How far the other tokens' stream has gone (migration 0152): the last block of its last range,
/// read, a gap or given up. It moves past a gap, which stays open until a read of exactly its
/// blocks fills it or its tries are spent.
pub async fn other_frontier(pool: &PgPool, network: &str) -> Result<Option<u64>, sqlx::Error> {
    let w: Option<i64> =
        sqlx::query_scalar("SELECT max(last_block) FROM other_token_ranges WHERE network = $1")
            .bind(network)
            .fetch_one(pool)
            .await?;
    Ok(w.and_then(|w| u64::try_from(w).ok()))
}

/// An open gap of the other tokens' stream: its blocks and how often it was tried.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OtherGap {
    /// Its first block.
    pub first: u64,
    /// Its last block.
    pub last: u64,
    /// How many tries failed so far (its `gap` rows).
    pub tries: u64,
}

/// What a search for a gap of the other tokens' stream to try again found ([`other_gap_to_retry`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GapSearch {
    /// An open gap whose last try is an hour old or more.
    Found(OtherGap),
    /// None among the gaps looked at, the most one search looks at; the last of them, its first
    /// and last block, where the next search goes on.
    NoneUpTo((u64, u64)),
    /// None from where the search started to the last gap.
    NoneAfter,
}

/// The first open gap of the other tokens' stream after `after` (its first and last block; `None`
/// from the start), in order of blocks, that is neither filled by a read of exactly its blocks,
/// given up, nor split (migration 0152), and whose last try is an hour old or more. One per call: a
/// pass retries one gap at most.
///
/// At most `limit` gaps are looked at (final review L3): the search walks the distinct gaps by the
/// `gap` rows' index, one index probe each, and looks a gap's filled, given-up or split row up by
/// equality on its blocks, so a call costs at most `limit` probes, however many gaps and tries
/// were recorded before; it never scans or groups every `gap` row. Its tries are counted only for
/// the gap it returns.
pub async fn other_gap_to_retry(
    pool: &PgPool,
    network: &str,
    after: Option<(u64, u64)>,
    limit: u64,
) -> Result<GapSearch, sqlx::Error> {
    let (first, last) = match after {
        Some((f, l)) => (i64_of(f)?, i64_of(l)?),
        None => (-1, -1),
    };
    let row: Option<(i64, i64, bool, Option<i64>, i64)> = sqlx::query_as(
        "WITH RECURSIVE seen (first_block, last_block, n) AS ( \
             (SELECT g.first_block, g.last_block, 1::bigint FROM other_token_ranges g \
              WHERE g.network = $1 AND g.outcome = 'gap' \
                AND (g.first_block, g.last_block) > ($2::bigint, $3::bigint) \
              ORDER BY g.first_block, g.last_block LIMIT 1) \
             UNION ALL \
             SELECT x.first_block, x.last_block, s.n + 1 FROM seen s \
             CROSS JOIN LATERAL (SELECT g.first_block, g.last_block FROM other_token_ranges g \
                 WHERE g.network = $1 AND g.outcome = 'gap' \
                   AND (g.first_block, g.last_block) > (s.first_block, s.last_block) \
                 ORDER BY g.first_block, g.last_block LIMIT 1) x \
             WHERE s.n < $4 \
         ), looked AS ( \
             SELECT s.first_block, s.last_block, s.n, \
                    NOT EXISTS (SELECT 1 FROM other_token_ranges c \
                                WHERE c.network = $1 AND c.outcome IN ('read', 'abandoned', 'split') \
                                  AND c.first_block = s.first_block AND c.last_block = s.last_block) \
                    AND (SELECT max(t.recorded_at) FROM other_token_ranges t \
                         WHERE t.network = $1 AND t.outcome = 'gap' \
                           AND t.first_block = s.first_block AND t.last_block = s.last_block) \
                        <= now() - interval '1 hour' AS due \
             FROM seen s \
         ) \
         SELECT l.first_block, l.last_block, l.due, \
                CASE WHEN l.due THEN (SELECT count(*) FROM other_token_ranges t \
                     WHERE t.network = $1 AND t.outcome = 'gap' \
                       AND t.first_block = l.first_block AND t.last_block = l.last_block) END, \
                l.n \
         FROM looked l WHERE l.due OR l.n = (SELECT max(n) FROM looked) \
         ORDER BY l.n LIMIT 1",
    )
    .bind(network)
    .bind(first)
    .bind(last)
    .bind(i64_of(limit.max(1))?)
    .fetch_optional(pool)
    .await?;
    let u = |n: i64| u64::try_from(n).map_err(|e| sqlx::Error::Decode(Box::new(e)));
    Ok(match row {
        Some((f, l, true, Some(tries), _)) => GapSearch::Found(OtherGap {
            first: u(f)?,
            last: u(l)?,
            tries: u(tries)?,
        }),
        Some((f, l, _, _, n)) if u(n)? >= limit.max(1) => GapSearch::NoneUpTo((u(f)?, u(l)?)),
        _ => GapSearch::NoneAfter,
    })
}

/// Splits a gap of the other tokens' stream that failed again in two halves (final review L2): one
/// `split` row of its blocks, which ends it, and one `gap` row for each half, which is its first
/// try, all with `reason`, in one transaction. Each half is tried an hour later, and split again
/// until one block is left, so a block that cannot be read hides only itself.
pub async fn split_other_gap(
    pool: &PgPool,
    network: &str,
    gap: OtherGap,
    head: &Header,
    reason: &str,
) -> Result<(), sqlx::Error> {
    let mid = gap.first + (gap.last - gap.first) / 2;
    let mut tx = pool.begin().await?;
    for (first, last, outcome) in [
        (gap.first, gap.last, "split"),
        (gap.first, mid, "gap"),
        (mid + 1, gap.last, "gap"),
    ] {
        sqlx::query(
            "INSERT INTO other_token_ranges (network, first_block, last_block, outcome, \
               final_block_number, final_block_hash, reason) VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(network)
        .bind(i64_of(first)?)
        .bind(i64_of(last)?)
        .bind(outcome)
        .bind(i64_of(head.number)?)
        .bind(head.hash.as_slice())
        .bind(reason)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await
}

/// Gives up a gap of the other tokens' stream after its tries (migration 0152): one `abandoned`
/// row, never tried again, and one `other-token-gap-abandoned` read anomaly, which
/// `ops_observables()` counts (`evm_read_anomalies_last_hour`), in one transaction.
pub async fn abandon_other_gap(
    pool: &PgPool,
    network: &str,
    gap: OtherGap,
    head: &Header,
    reason: &str,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO other_token_ranges (network, first_block, last_block, outcome, \
           final_block_number, final_block_hash, reason) \
         VALUES ($1, $2, $3, 'abandoned', $4, $5, $6)",
    )
    .bind(network)
    .bind(i64_of(gap.first)?)
    .bind(i64_of(gap.last)?)
    .bind(i64_of(head.number)?)
    .bind(head.hash.as_slice())
    .bind(reason)
    .execute(&mut *tx)
    .await?;
    record_read_anomaly(
        &mut tx,
        network,
        "other-token-gap-abandoned",
        &serde_json::json!({
            "first_block": gap.first,
            "last_block": gap.last,
            "tries": gap.tries,
            "reason": reason,
        }),
    )
    .await?;
    tx.commit().await
}

/// Records a read anomaly of `network` (migration 0152, `evm_read_anomalies`): `kind` is
/// `priority-fee-disagreement` or `other-token-gap-abandoned`.
pub async fn record_read_anomaly(
    conn: &mut PgConnection,
    network: &str,
    kind: &str,
    detail: &serde_json::Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO evm_read_anomalies (network, kind, detail) VALUES ($1, $2, $3::text::jsonb)",
    )
    .bind(network)
    .bind(kind)
    .bind(detail.to_string())
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Every token ever admitted on `network` (migration 0152, `admitted_token_history`), as the store
/// spells them. A token no longer admitted is in it.
pub async fn tokens_ever_admitted(
    pool: &PgPool,
    network: &str,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT token FROM admitted_token_history WHERE network = $1 ORDER BY token")
        .bind(network)
        .fetch_all(pool)
        .await
}

/// The latest final head recorded for `network`, the point the other tokens' stream records its
/// ranges under. Only its number, hash and time are the store's; the rest is empty.
pub async fn latest_final_head(
    pool: &PgPool,
    network: &str,
) -> Result<Option<Header>, sqlx::Error> {
    let row: Option<(i64, Vec<u8>, i64)> = sqlx::query_as(
        "SELECT block_number, block_hash, extract(epoch FROM block_time)::bigint FROM final_heads \
         WHERE network = $1 ORDER BY block_number DESC LIMIT 1",
    )
    .bind(network)
    .fetch_optional(pool)
    .await?;
    Ok(row.and_then(|(n, h, t)| {
        Some(Header {
            number: u64::try_from(n).ok()?,
            hash: alloy::primitives::B256::try_from(h.as_slice()).ok()?,
            parent_hash: alloy::primitives::B256::ZERO,
            timestamp: u64::try_from(t).ok()?,
            base_fee: None,
        })
    }))
}

/// Records one failed try at blocks `first` to `last` of the other tokens' stream under `head`.
/// Each try is a row, so a gap's tries and its last try are counted (migration 0152).
pub async fn record_other_gap(
    pool: &PgPool,
    network: &str,
    first: u64,
    last: u64,
    head: &Header,
    reason: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO other_token_ranges (network, first_block, last_block, outcome, \
           final_block_number, final_block_hash, reason) VALUES ($1, $2, $3, 'gap', $4, $5, $6)",
    )
    .bind(network)
    .bind(i64_of(first)?)
    .bind(i64_of(last)?)
    .bind(i64_of(head.number)?)
    .bind(head.hash.as_slice())
    .bind(reason)
    .execute(pool)
    .await?;
    Ok(())
}

/// The coordinates (block hash, log index) of the references recorded `Payout`s in blocks
/// `first` to `last` hold: a paired reference is never recorded on its own.
pub async fn paired_references(
    pool: &PgPool,
    network: &str,
    first: u64,
    last: u64,
) -> Result<HashSet<(Vec<u8>, u64)>, sqlx::Error> {
    let rows: Vec<(Vec<u8>, i64)> = sqlx::query_as(
        "SELECT block_hash, (detail ->> 'reference_log_index')::bigint FROM observations \
         WHERE network = $1 AND block_number BETWEEN $2 AND $3 \
           AND detail ->> 'event' = 'Payout' AND detail ? 'reference_log_index'",
    )
    .bind(network)
    .bind(i64_of(first)?)
    .bind(i64_of(last)?)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(h, i)| Some((h, u64::try_from(i).ok()?)))
        .collect())
}
