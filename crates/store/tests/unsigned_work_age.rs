// Copyright (c) 2026 Pagos Cube LLC
// SPDX-License-Identifier: GPL-3.0-or-later
//! `REQ-ST-6` (migration 0158): how long work has been waiting for its signature, per route.
//!
//! * `unsigned_work_age_seconds`: over the transfers in `Source-Final` holding no condition, the
//!   age of the oldest since it last entered or was recorded in that state.
//! * `source_final_total_age_seconds`: over every transfer in `Source-Final`, the age of the oldest
//!   since it first got there.
//!
//! Times are backdated as the migration owner with the store's triggers off (the records are
//! append-only), in the transfer, its transitions and its event log entries alike.

mod common;

use common::*;
use sqlx::PgPool;

const DOWN: &str = "tests/migrations/0158_unsigned_work_age.down.sql";
const UP: &str = "migrations/0158_unsigned_work_age.up.sql";
const UNSIGNED: &str = "unsigned_work_age_seconds";
const TOTAL: &str = "source_final_total_age_seconds";
/// How far a measured age may run past the one set.
const SLACK: i64 = 120;

/// Declares `origin-a`, its reserve and `asset-a` (by a deposit that is left in `Source-Final`
/// unless moved on), and the two routes.
async fn routes(pool: &PgPool) {
    exec(
        pool,
        "INSERT INTO networks (network, role, address_format) \
           VALUES ('origin-a', 'origin', 'opaque') ON CONFLICT DO NOTHING; \
         INSERT INTO assets (asset, precision, assurance_class) VALUES ('asset-a', 6, 'public') \
           ON CONFLICT DO NOTHING; \
         INSERT INTO reserves (asset, network, address) \
           VALUES ('asset-a', 'origin-a', '0xreserve-for-tests-origin-a') ON CONFLICT DO NOTHING; \
         INSERT INTO routes (asset, network, direction, minimum, maximum, window_limit, \
             window_seconds, capacity, cutoffs, completion_budget_seconds) \
           VALUES ('asset-a', 'origin-a', 'deposit', 1, 1000000, 10000000, 86400, 10, '[]', 3600), \
                  ('asset-a', 'origin-a', 'withdrawal', 1, 1000000, 10000000, 86400, 10, '[]', 3600)",
    )
    .await;
}

/// A metric's value on the `asset-a`/`origin-a` route of `direction`, in whole seconds; `None` is
/// NULL.
async fn age(pool: &PgPool, metric: &str, direction: &str) -> Option<i64> {
    let rows: Vec<Option<i64>> = sqlx::query_scalar(
        "SELECT floor(value)::bigint FROM ops_observables() WHERE metric = $1 AND asset = 'asset-a' \
           AND network = 'origin-a' AND direction = $2",
    )
    .bind(metric)
    .bind(direction)
    .fetch_all(pool)
    .await
    .expect("read ops_observables");
    assert_eq!(rows.len(), 1, "{metric} {direction}: {rows:?}");
    rows[0]
}

#[track_caller]
fn aged(value: Option<i64>, seconds: i64) {
    let v = value.expect("known");
    assert!(
        (seconds..seconds + SLACK).contains(&v),
        "{v} is not {seconds} s"
    );
}

/// Sets when transfer `id` was recorded (`step` 0) or its `step`th transition was (from 1), as
/// `ago` seconds before now, in the event log too.
async fn recorded(pool: &PgPool, id: i64, step: i64, ago: i64) {
    let at = format!("now() - make_interval(secs => {ago})");
    let sql = if step == 0 {
        format!(
            "UPDATE transfers SET created_at = {at} WHERE id = {id}; \
             UPDATE event_log SET appended_at = {at} WHERE transfer_id = {id} AND kind = 'transfer'"
        )
    } else {
        let offset = step - 1;
        format!(
            "UPDATE transitions SET seen_at = {at} WHERE id = (SELECT id FROM transitions \
                 WHERE transfer_id = {id} ORDER BY id OFFSET {offset} LIMIT 1); \
             UPDATE event_log SET appended_at = {at} WHERE seq = (SELECT seq FROM event_log \
                 WHERE transfer_id = {id} AND kind = 'transition' ORDER BY seq \
                 OFFSET {offset} LIMIT 1)"
        )
    };
    exec(
        pool,
        &format!("SET LOCAL session_replication_role = replica; {sql}"),
    )
    .await;
}

/// A deposit requested, then brought to `Source-Final`: transition 1 is to `Accepted`, 2 to
/// `Source-Final`. Recorded `ago + 100` seconds ago, in `Source-Final` for `ago`.
async fn waiting_deposit(pool: &PgPool, reference: &str, block: i64, ago: i64) -> i64 {
    let id = transfer(pool, reference).await;
    to_source_final(pool, id, block).await;
    recorded(pool, id, 0, ago + 100).await;
    recorded(pool, id, 1, ago + 50).await;
    recorded(pool, id, 2, ago).await;
    id
}

/// Records transfer `id` in `Source-Final` again, holding `condition` (none: the hold is lifted).
async fn condition(pool: &PgPool, id: i64, condition: Option<&str>) {
    sqlx::query(
        "INSERT INTO transitions (transfer_id, from_state, to_state, condition) \
         VALUES ($1, 'Source-Final', 'Source-Final', $2::transfer_condition)",
    )
    .bind(id)
    .bind(condition)
    .execute(pool)
    .await
    .expect("record the condition");
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_st_6_a_deposit_waiting_without_a_hold_is_aged_since_it_entered_source_final(
    pool: PgPool,
) {
    routes(&pool).await;
    waiting_deposit(&pool, "u-wait", 100, 1200).await;
    aged(age(&pool, UNSIGNED, "deposit").await, 1200);
    aged(age(&pool, TOTAL, "deposit").await, 1200);
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_st_6_a_held_deposit_counts_in_the_total_age_only(pool: PgPool) {
    routes(&pool).await;
    let held = waiting_deposit(&pool, "u-held", 100, 5000).await;
    condition(&pool, held, Some("CND-MintWindow")).await;
    recorded(&pool, held, 3, 100).await;
    assert_eq!(age(&pool, UNSIGNED, "deposit").await, Some(0));
    aged(age(&pool, TOTAL, "deposit").await, 5000);
    // Beside one that waits without a hold, the held one does not age the unsigned work.
    waiting_deposit(&pool, "u-free", 200, 700).await;
    aged(age(&pool, UNSIGNED, "deposit").await, 700);
    aged(age(&pool, TOTAL, "deposit").await, 5000);
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_st_6_a_lifted_hold_restarts_the_unsigned_age_and_not_the_total(pool: PgPool) {
    routes(&pool).await;
    let id = waiting_deposit(&pool, "u-lifted", 100, 7200).await;
    condition(&pool, id, Some("CND-MintWindow")).await;
    condition(&pool, id, None).await;
    recorded(&pool, id, 3, 4000).await;
    recorded(&pool, id, 4, 300).await;
    aged(age(&pool, UNSIGNED, "deposit").await, 300);
    aged(age(&pool, TOTAL, "deposit").await, 7200);
}

/// A directed deposit, made by `directed_deposit()` as the core makes it: born in `Source-Final`,
/// with no transition.
async fn directed_deposit(pool: &PgPool) -> i64 {
    const RESERVE: &str = "0xA0b86991c6218b36C1d19D4a2e9Eb0cE3606eB48";
    const DIRECTING: &str = "0xD1Ec7ed00000000000000000000000000000d1ec";
    exec(
        pool,
        &format!(
            "INSERT INTO networks (network, role, address_format) VALUES \
               ('issuing', 'issuing', 'ss58'), ('origin-a', 'origin', 'evm'); \
             INSERT INTO assets (asset, precision, assurance_class) VALUES ('asset-a', 6, 'public'); \
             INSERT INTO admitted_tokens (network, token, asset, precision) VALUES \
               ('origin-a', 'token-a', 'asset-a', 6); \
             INSERT INTO reserves (asset, network, address) VALUES \
               ('asset-a', 'origin-a', '{RESERVE}'); \
             INSERT INTO directing_code (asset, network, address, token, minimum, maximum, \
                 from_block, reference) VALUES \
               ('asset-a', 'origin-a', '{DIRECTING}', 'token-a', 1, 6000000, 0, \
                'directing code declared for the tests (REQ-AS-11)'); \
             INSERT INTO routes (asset, network, direction, minimum, maximum, window_limit, \
                 window_seconds, capacity, cutoffs, completion_budget_seconds) \
               VALUES ('asset-a', 'origin-a', 'deposit', 1, 6000000, 10000000, 86400, 10, '[]', \
                 3600); \
             INSERT INTO observations (network, block_number, block_hash, block_time, \
                 position_kind, position_index, token, amount, sender, recipient, executed, kind, \
                 detail) \
               VALUES ('origin-a', 7, '\\xaa', '{BLOCK_TIME}', 'log', 1, 'token-a', 5000000, \
                 '0xfunder', '{RESERVE}', TRUE, 'directed_arrival', jsonb_build_object( \
                   'event', 'DirectedArrival', 'directing', '{DIRECTING}', 'direction_log', 2, \
                   'recipient', \
                   '0x8eaf04151687736326c9fea17e25fc5287613693c912909cb226aa4794f26a48', \
                   'refund', '0x52908400098527886E0F7030069857D2E4169EE7')); \
             INSERT INTO final_heads (network, block_number, block_hash, block_time) \
               VALUES ('origin-a', 27, '\\xff', '{BLOCK_TIME}'); \
             INSERT INTO observation_outcomes (observation_id, outcome, final_block_number, \
                 final_block_hash) SELECT id, 'final', 27, '\\xff' FROM observations"
        ),
    )
    .await;
    sqlx::query_scalar("SELECT directed_deposit('origin-a', 7, '\\xaa', 'log', 1)")
        .fetch_one(pool)
        .await
        .expect("the directed deposit")
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_st_6_a_directed_deposit_born_in_source_final_is_aged_from_its_creation(pool: PgPool) {
    let id = directed_deposit(&pool).await;
    let transitions: i64 = sqlx::query_scalar("SELECT count(*) FROM transitions")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(transitions, 0, "born in Source-Final, by no transition");
    recorded(&pool, id, 0, 5000).await;
    aged(age(&pool, UNSIGNED, "deposit").await, 5000);
    aged(age(&pool, TOTAL, "deposit").await, 5000);
    // Held, then released: the total still counts from its creation.
    condition(&pool, id, Some("CND-MintWindow")).await;
    recorded(&pool, id, 1, 4000).await;
    assert_eq!(age(&pool, UNSIGNED, "deposit").await, Some(0));
    aged(age(&pool, TOTAL, "deposit").await, 5000);
    condition(&pool, id, None).await;
    recorded(&pool, id, 2, 200).await;
    aged(age(&pool, UNSIGNED, "deposit").await, 200);
    aged(age(&pool, TOTAL, "deposit").await, 5000);
}

/// A withdrawal of a redemption, in `Source-Final` for `ago` seconds.
async fn waiting_withdrawal(pool: &PgPool, ago: i64) -> i64 {
    exec(
        pool,
        "INSERT INTO networks (network, role, address_format) \
           VALUES ('issuing', 'issuing', 'ss58') ON CONFLICT DO NOTHING",
    )
    .await;
    redemption_observed(
        pool,
        "issuing",
        300,
        "cc",
        "0xredeemer",
        "0101",
        "asset-a",
        "1000",
        "origin-a",
        "0xbeneficiary",
    )
    .await;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO transfers (bridge_reference, request_reference, kind, asset, amount, \
             destination_network, destination, state, source_network, source_block_number, \
             source_block_hash, source_position_kind, source_position_index, on_chain_reference, \
             redeemer) \
         VALUES ('u-w', 'req-u-w', 'withdrawal', 'asset-a', 1000, 'origin-a', '0xbeneficiary', \
             'Received', 'issuing', 300, '\\xcc', 'log', 0, '\\x0101', '0xredeemer') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .expect("insert the withdrawal");
    bare_transition(pool, id, "Received", "Accepted")
        .await
        .expect("Received -> Accepted");
    finalise_source(pool, id).await;
    sqlx::query(
        "INSERT INTO transitions (transfer_id, from_state, to_state, network, block_number, \
             block_hash, block_time) \
         VALUES ($1, 'Accepted', 'Source-Final', 'issuing', 300, '\\xcc', '2026-10-13T00:00:00Z')",
    )
    .bind(id)
    .execute(pool)
    .await
    .expect("Accepted -> Source-Final");
    recorded(pool, id, 0, ago + 100).await;
    recorded(pool, id, 1, ago + 50).await;
    recorded(pool, id, 2, ago).await;
    id
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_st_6_a_withdrawal_waiting_for_its_signature_is_aged(pool: PgPool) {
    routes(&pool).await;
    waiting_withdrawal(&pool, 900).await;
    aged(age(&pool, UNSIGNED, "withdrawal").await, 900);
    aged(age(&pool, TOTAL, "withdrawal").await, 900);
    assert_eq!(age(&pool, UNSIGNED, "deposit").await, Some(0));
    assert_eq!(age(&pool, TOTAL, "deposit").await, Some(0));
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_st_6_a_delivering_transfer_counts_in_neither_and_an_empty_route_reads_zero(
    pool: PgPool,
) {
    routes(&pool).await;
    let id = waiting_deposit(&pool, "u-gone", 100, 9000).await;
    walk(&pool, id, &["Source-Final", "Delivering"]).await;
    for direction in ["deposit", "withdrawal"] {
        assert_eq!(age(&pool, UNSIGNED, direction).await, Some(0));
        assert_eq!(age(&pool, TOTAL, direction).await, Some(0));
    }
}

/// A transfer in `Source-Final` that no record says got there (only reachable with the store's
/// triggers off) makes its route's ages unknown, not young.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_st_6_a_time_that_cannot_be_known_is_null_not_zero(pool: PgPool) {
    routes(&pool).await;
    waiting_deposit(&pool, "u-known", 100, 800).await;
    let id = transfer(&pool, "u-unknown").await;
    bare_transition(&pool, id, "Received", "Accepted")
        .await
        .unwrap();
    bind_source(&pool, id, 200).await;
    exec(
        &pool,
        &format!(
            "SET LOCAL session_replication_role = replica; \
             UPDATE transfers SET state = 'Source-Final' WHERE id = {id}"
        ),
    )
    .await;
    assert_eq!(age(&pool, UNSIGNED, "deposit").await, None);
    assert_eq!(age(&pool, TOTAL, "deposit").await, None);
    assert_eq!(age(&pool, UNSIGNED, "withdrawal").await, Some(0));
}

/// The ages are what the event log says of the same rows: the last `Source-Final` record of an
/// unheld transfer, and the first of any.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_st_6_the_ages_are_those_the_event_log_gives(pool: PgPool) {
    let born = directed_deposit(&pool).await;
    recorded(&pool, born, 0, 6000).await;
    condition(&pool, born, Some("CND-MintWindow")).await;
    condition(&pool, born, None).await;
    recorded(&pool, born, 1, 3000).await;
    recorded(&pool, born, 2, 2500).await;
    // The ordinary deposits' arrivals, at the reserve declared above.
    exec(
        &pool,
        &format!(
            "INSERT INTO observations (network, block_number, block_hash, block_time, \
                 position_kind, position_index, token, amount, sender, recipient, executed, kind) \
             SELECT 'origin-a', b, '\\xaa', '{BLOCK_TIME}', 'log', 0, 'token-a', 1000, \
                 '0xsender-for-tests', address, TRUE, 'arrival' \
             FROM reserves, unnest(ARRAY[100, 200]) AS b"
        ),
    )
    .await;
    waiting_deposit(&pool, "u-plain", 100, 1800).await;
    let held = waiting_deposit(&pool, "u-held", 200, 8000).await;
    condition(&pool, held, Some("CND-MintWindow")).await;
    recorded(&pool, held, 3, 40).await;

    const RECORDS: &str = "FROM event_log WHERE payload ->> 'bridge_reference' = \
         t.bridge_reference AND kind IN ('transition', 'transfer') AND CASE kind \
         WHEN 'transition' THEN payload ->> 'to_state' ELSE payload ->> 'state' END = 'Source-Final'";
    let compared: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(&format!(
        "WITH log AS ( \
           SELECT t.condition, e.first, e.last FROM transfer_status t \
           JOIN LATERAL (SELECT min(appended_at) AS first, max(appended_at) AS last {RECORDS}) e \
             ON true \
           WHERE t.state::text = 'Source-Final'), \
         expected AS ( \
           SELECT '{UNSIGNED}' AS metric, \
                  extract(epoch FROM now() - min(last))::numeric AS value \
           FROM log WHERE condition IS NULL \
           UNION ALL \
           SELECT '{TOTAL}', extract(epoch FROM now() - min(first))::numeric FROM log) \
         SELECT e.metric, e.value::text, o.value::text FROM expected e \
         LEFT JOIN ops_observables() o ON o.metric = e.metric AND o.direction = 'deposit'"
    ))
    .fetch_all(&pool)
    .await
    .expect("compare");
    assert_eq!(compared.len(), 2);
    for (metric, log, function) in compared {
        assert!(log.is_some(), "{metric}");
        assert_eq!(function, log, "{metric}");
    }
}

/// Every metric that existed before 0158 gives the same rows with and without it; the reversal
/// and the migration are run in one transaction, so `now()` is the same for both reads.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_st_6_the_earlier_metrics_are_unchanged(pool: PgPool) {
    routes(&pool).await;
    waiting_deposit(&pool, "u-a", 100, 1000).await;
    let held = waiting_deposit(&pool, "u-b", 200, 2000).await;
    condition(&pool, held, Some("CND-FeeShort")).await;
    let gone = waiting_deposit(&pool, "u-c", 300, 3000).await;
    walk(&pool, gone, &["Source-Final", "Delivering"]).await;
    let file = |path: &str| {
        let path = format!("{}/{path}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    };
    const ROWS: &str = "SELECT concat_ws('|', metric, coalesce(asset, '-'), \
         coalesce(network, '-'), coalesce(direction, '-'), coalesce(value::text, 'null')) \
         FROM ops_observables() ORDER BY 1";

    let mut tx = pool.begin().await.unwrap();
    exec_tx(&mut tx, &file(DOWN)).await;
    let before: Vec<String> = sqlx::query_scalar(ROWS).fetch_all(&mut *tx).await.unwrap();
    exec_tx(&mut tx, &file(UP)).await;
    let after: Vec<String> = sqlx::query_scalar(ROWS).fetch_all(&mut *tx).await.unwrap();
    tx.rollback().await.unwrap();

    let new = |r: &String| r.starts_with(UNSIGNED) || r.starts_with(TOTAL);
    assert!(before.len() > 10, "{before:?}");
    assert!(!before.iter().any(new), "{before:?}");
    assert_eq!(after.iter().filter(|r| new(r)).count(), 4, "{after:?}");
    let kept: Vec<String> = after.iter().filter(|r| !new(r)).cloned().collect();
    assert_eq!(kept, before);
}
