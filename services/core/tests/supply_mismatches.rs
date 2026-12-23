// Copyright (c) 2026 Pagos Cube LLC
// SPDX-License-Identifier: GPL-3.0-or-later
//! Issue #156: `supply_mismatches` no longer reads the whole supply history. These tests hold its
//! result to that of the window-function query it replaced, carried here as the reference, so that
//! every mismatch event `INV-4` is raised on is still found (PR #50 re-check S-2), including after
//! readings recorded late, at older blocks.

mod common;

use bezent_core_service::reserve::readings::supply_mismatches;
use common::*;
use serde_json::json;
use sqlx::PgPool;

/// The second bridged asset and a second issuing network, beside the seeded ones.
const OTHER_ASSET: &str = "bBTC";
const OTHER_SUBJECT: &str = "Here(103)";
const OTHER_ISSUING: &str = "kreivo-two";

/// The query before issue #156: `lag()` over every flagged or known supply reading of the asset.
const REFERENCE: &str = "\
    SELECT e.id, e.network, e.block_number, e.block_hash, e.contract_supply, e.issuance, \
           e.difference \
    FROM (SELECT r.id, r.network, r.block_number, r.block_hash, \
              r.detail ->> 'contract_supply' AS contract_supply, \
              r.detail ->> 'issuance' AS issuance, \
              CASE WHEN r.detail ->> 'issuance' ~ '^[0-9]{1,78}$' \
                    AND r.detail ->> 'contract_supply' ~ '^[0-9]{1,78}$' \
                   THEN ((r.detail ->> 'issuance')::numeric \
                         - (r.detail ->> 'contract_supply')::numeric)::text \
                   ELSE 'unknown' END AS difference, \
              r.mismatch, \
              lag(r.mismatch) OVER w AS before_flagged, \
              lag(CASE WHEN r.detail ->> 'issuance' ~ '^[0-9]{1,78}$' \
                        AND r.detail ->> 'contract_supply' ~ '^[0-9]{1,78}$' \
                       THEN ((r.detail ->> 'issuance')::numeric \
                             - (r.detail ->> 'contract_supply')::numeric)::text \
                       ELSE 'unknown' END) OVER w AS before_difference \
          FROM reserve_readings r \
          JOIN networks n ON n.network = r.network AND n.role = 'issuing' \
          WHERE r.kind = 'supply' AND (r.mismatch OR r.amount IS NOT NULL) \
            AND r.subject = (SELECT a.issuing_asset FROM assets a WHERE a.asset = $1) \
          WINDOW w AS (PARTITION BY r.network ORDER BY r.block_number, r.id)) AS e \
    WHERE e.mismatch \
      AND (e.before_flagged IS NOT TRUE OR e.before_difference IS DISTINCT FROM e.difference) \
    ORDER BY e.id";

/// What a supply reading says.
#[derive(Clone, Copy, Debug)]
enum Says {
    /// The counts agree.
    Clean,
    /// Issuance minus the component's count is this: flagged.
    Differs(i64),
    /// Unknown, and not flagged.
    Unknown,
    /// Flagged, with no amount and no counts.
    FlaggedNoAmount,
    /// Flagged, with a known amount and a count that is no number.
    FlaggedNoCount,
}

async fn world(pool: &PgPool) {
    seed(pool).await;
    // The store admits one issuing network; drop that here so the per-network order is exercised.
    exec(
        pool,
        &format!(
            "DROP INDEX networks_one_issuing; \
             INSERT INTO networks (network, role, address_format) \
               VALUES ('{OTHER_ISSUING}', 'issuing', 'ss58'); \
             INSERT INTO assets (asset, precision, assurance_class, issuing_asset) \
               VALUES ('{OTHER_ASSET}', 6, 'public', '{OTHER_SUBJECT}'), \
                      ('bNONE', 6, 'public', NULL);"
        ),
    )
    .await;
}

async fn record(pool: &PgPool, network: &str, block: i64, subject: &str, says: Says) {
    head(pool, network, block).await;
    let (amount, mismatch, detail) = match says {
        Says::Clean => (
            Some(1_000),
            false,
            json!({"issuance": "1000", "contract_supply": "1000"}),
        ),
        Says::Differs(d) => (
            Some(1_000 + d),
            true,
            json!({"issuance": (1_000 + d).to_string(), "contract_supply": "1000"}),
        ),
        Says::Unknown => (None, false, json!({})),
        Says::FlaggedNoAmount => (None, true, json!({})),
        Says::FlaggedNoCount => (
            Some(1_000),
            true,
            json!({"issuance": "1000", "contract_supply": null}),
        ),
    };
    sqlx::query(
        "INSERT INTO reserve_readings (network, block_number, block_hash, kind, subject, holder, \
             amount, unknown_reason, mismatch, detail) \
         VALUES ($1, $2, $3, 'supply', $4, '', $5::numeric, $6, $7, $8::text::jsonb)",
    )
    .bind(network)
    .bind(block)
    .bind(hash(network, block))
    .bind(subject)
    .bind(amount.map(|a: i64| a.to_string()))
    .bind(amount.is_none().then_some("the providers disagree"))
    .bind(mismatch)
    .bind(detail.to_string())
    .execute(pool)
    .await
    .unwrap();
}

type Event = (
    i64,
    String,
    i64,
    Vec<u8>,
    Option<String>,
    Option<String>,
    String,
);

/// Asserts both queries give the same events for every asset, and returns how many there are.
async fn assert_same(pool: &PgPool, context: &str) -> usize {
    let mut conn = pool.acquire().await.unwrap();
    let mut events = 0;
    for asset in [ASSET, OTHER_ASSET, "bNONE", "no such asset"] {
        let reference: Vec<Event> = sqlx::query_as(REFERENCE)
            .bind(asset)
            .fetch_all(&mut *conn)
            .await
            .unwrap();
        let found: Vec<Event> = supply_mismatches(&mut conn, asset)
            .await
            .unwrap()
            .into_iter()
            .map(|m| {
                (
                    m.reading,
                    m.network,
                    m.block_number,
                    m.block_hash,
                    m.contract_supply,
                    m.issuance,
                    m.difference,
                )
            })
            .collect();
        assert_eq!(found, reference, "{asset}, {context}");
        events += found.len();
    }
    events
}

/// The blocks at which `ASSET`'s events start, in the order their readings were recorded.
async fn event_blocks(pool: &PgPool) -> Vec<i64> {
    let mut conn = pool.acquire().await.unwrap();
    supply_mismatches(&mut conn, ASSET)
        .await
        .unwrap()
        .iter()
        .map(|m| m.block_number)
        .collect()
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn inv_4_events_follow_block_order_whenever_a_reading_is_recorded(pool: PgPool) {
    world(&pool).await;
    let at = async |block, says| {
        record(&pool, ISSUING, block, ISSUING_ASSET, says).await;
        assert_same(&pool, &format!("after block {block}: {says:?}")).await;
    };

    at(100, Says::Differs(-5)).await;
    // The same difference standing, past an unknown reading and a gap in blocks: one event.
    at(101, Says::Unknown).await;
    at(150, Says::Differs(-5)).await;
    assert_eq!(event_blocks(&pool).await, [100]);
    // Cleared, then back with the same difference: a new event (S-2).
    at(160, Says::Clean).await;
    at(170, Says::Differs(-5)).await;
    assert_eq!(event_blocks(&pool).await, [100, 170]);
    // A clean reading recorded late, between two flagged ones: the later one now starts an event.
    at(120, Says::Clean).await;
    assert_eq!(event_blocks(&pool).await, [100, 150, 170]);
    // A flagged reading recorded late, before the first: it takes over that event.
    at(90, Says::Differs(-5)).await;
    assert_eq!(event_blocks(&pool).await, [150, 170, 90]);
    // A late mismatch far below everything, cleared at once: still found.
    at(10, Says::Differs(7)).await;
    at(11, Says::Clean).await;
    assert_eq!(event_blocks(&pool).await, [150, 170, 90, 10]);
    // Another difference, and flagged readings with no amount or no count.
    at(180, Says::Differs(7)).await;
    at(181, Says::FlaggedNoAmount).await;
    at(182, Says::FlaggedNoCount).await;
    assert_eq!(event_blocks(&pool).await, [150, 170, 90, 10, 180, 181]);
    // Another asset's and another network's readings are no predecessor.
    record(&pool, ISSUING, 179, OTHER_SUBJECT, Says::Differs(7)).await;
    record(&pool, OTHER_ISSUING, 179, ISSUING_ASSET, Says::Differs(7)).await;
    assert_same(&pool, "with another asset and network").await;
    assert_eq!(event_blocks(&pool).await, [150, 170, 90, 10, 180, 181, 179]);
}

/// A small fixed-seed generator (`SplitMix64`), so a failure reproduces.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)) % n
    }
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn inv_4_events_match_the_reference_on_generated_histories(pool: PgPool) {
    world(&pool).await;
    let mut rng = Rng(156);
    let mut taken = std::collections::HashSet::new();
    let mut events = 0;
    for step in 0..1_500 {
        let network = [ISSUING, ISSUING, OTHER_ISSUING][rng.below(3) as usize];
        let subject = [ISSUING_ASSET, ISSUING_ASSET, OTHER_SUBJECT][rng.below(3) as usize];
        // Blocks come in any order, with gaps.
        let block = rng.below(2_000) as i64;
        if !taken.insert((network, subject, block)) {
            continue;
        }
        let says = match rng.below(12) {
            0..=3 => Says::Clean,
            4..=6 => Says::Differs(5),
            7 => Says::Differs(-5),
            8 => Says::Differs(7),
            9 => Says::Unknown,
            10 => Says::FlaggedNoAmount,
            _ => Says::FlaggedNoCount,
        };
        record(&pool, network, block, subject, says).await;
        if step % 50 == 0 {
            assert_same(&pool, &format!("step {step}")).await;
        }
    }
    events += assert_same(&pool, "at the end").await;
    assert!(
        events > 100,
        "only {events} events: the histories are too tame"
    );

    // A network that stops being the issuing one drops out of both.
    exec(
        &pool,
        &format!("UPDATE networks SET role = 'origin' WHERE network = '{OTHER_ISSUING}'"),
    )
    .await;
    assert!(assert_same(&pool, "after the network's role changed").await < events);
}
