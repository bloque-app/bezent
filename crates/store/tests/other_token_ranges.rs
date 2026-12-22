// Copyright (c) 2026 Pagos Cube LLC
// SPDX-License-Identifier: GPL-3.0-or-later
//! Migration 0152 (F-009, GHSA-36gm-47hq-pfx7): over a store the EVM endpoint already read, the
//! other tokens' ranges are seeded up to each EVM origin network's watermark (the endpoint before it
//! read every token's transfers that far), and every token ever admitted is in
//! `admitted_token_history`, from the declarations, the reserve readings and, after it, a trigger.

mod common;

use common::{REVERSIBLE_MIGRATOR, exec};
use sqlx::PgPool;

#[sqlx::test(migrations = false)]
async fn ghsa_36gm_0152_seeds_the_other_ranges_to_the_watermark_and_the_token_history(
    pool: PgPool,
) {
    REVERSIBLE_MIGRATOR.run(&pool).await.expect("up");
    REVERSIBLE_MIGRATOR
        .undo(&pool, 151)
        .await
        .expect("down to 0151");
    exec(
        &pool,
        "INSERT INTO networks (network, role, address_format) VALUES \
           ('kreivo', 'issuing', 'ss58'), ('polygon', 'origin', 'evm'), ('base', 'origin', 'evm'); \
         INSERT INTO assets (asset, precision, assurance_class) VALUES ('bUSDC', 6, 'public'); \
         INSERT INTO admitted_tokens (network, token, asset, precision) \
           VALUES ('polygon', '0x00000000000000000000000000000000000000c1', 'bUSDC', 6); \
         INSERT INTO final_heads (network, block_number, block_hash, block_time) \
           VALUES ('polygon', 250, '\\x0250', now()); \
         INSERT INTO reserve_readings (network, block_number, block_hash, kind, subject, holder, amount) \
           VALUES ('polygon', 250, '\\x0250', 'reserve', '0x00000000000000000000000000000000000000c0', \
                   '0x00000000000000000000000000000000000000a1', 5); \
         INSERT INTO observation_ranges (network, first_block, last_block, outcome, \
             final_block_number, final_block_hash, reason) VALUES \
           ('polygon', 100, 199, 'read', 250, '\\x0250', NULL), \
           ('polygon', 200, 249, 'read', 260, '\\x0260', NULL), \
           ('polygon', 250, 250, 'gap', 260, '\\x0260', 'HTTP 503'), \
           ('kreivo', 1, 50, 'read', 60, '\\x60', NULL)",
    )
    .await;
    REVERSIBLE_MIGRATOR.run(&pool).await.expect("0152 applies");

    // One read range per EVM origin network the endpoint read, to its watermark, under the final
    // point the last range was read at. None for a network never read (base) or the issuing one.
    let seeded: Vec<(String, i64, i64, String, i64, Vec<u8>)> = sqlx::query_as(
        "SELECT network, first_block, last_block, outcome, final_block_number, final_block_hash \
         FROM other_token_ranges ORDER BY network",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        seeded,
        [(
            "polygon".to_owned(),
            100,
            249,
            "read".to_owned(),
            260,
            vec![0x02, 0x60]
        )]
    );

    // Every token admitted, or read as reserve, before 0152; and one admitted after it, by the
    // trigger. Removing a declaration leaves its history.
    exec(
        &pool,
        "INSERT INTO admitted_tokens (network, token, asset, precision) \
           VALUES ('base', '0x00000000000000000000000000000000000000c2', 'bUSDC', 6); \
         DELETE FROM admitted_tokens WHERE network = 'polygon'",
    )
    .await;
    let history: Vec<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT network, token, asset FROM admitted_token_history ORDER BY network, token",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        history,
        [
            (
                "base".to_owned(),
                "0x00000000000000000000000000000000000000c2".to_owned(),
                Some("bUSDC".to_owned())
            ),
            (
                "polygon".to_owned(),
                "0x00000000000000000000000000000000000000c0".to_owned(),
                None
            ),
            (
                "polygon".to_owned(),
                "0x00000000000000000000000000000000000000c1".to_owned(),
                Some("bUSDC".to_owned())
            ),
        ]
    );
    let refused = sqlx::query("DELETE FROM admitted_token_history")
        .execute(&pool)
        .await;
    assert!(refused.is_err(), "the history is append-only");

    // The paired-reference look has an index by block.
    let indexed: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_indexes WHERE tablename = 'observations' \
                        AND indexname = 'observations_by_block')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(indexed);
}
