// Copyright (c) 2026 Pagos Cube LLC
// SPDX-License-Identifier: GPL-3.0-or-later
//! Migration 0153: three rules a service's code held alone, now held by the store as well, each
//! checked through a real service login (a member of one role, as the services log in), with the
//! legitimate writer's path shown to pass and the owner (drills, restores) not held to them.
//!
//! - A withdrawal is its redemption's (`REQ-OT-1`, `REQ-OT-2`, `REQ-RQ-7`, `INV-7`): its source is an
//!   executed `redemption` on the issuing network, and its redeemer, on-chain reference,
//!   destination, destination network, asset and amount are the redemption's.
//! - A proof of non-execution rests on recorded chain facts (`REQ-NX-1`, `REQ-NX-2`, `INV-8`): its
//!   final point is a recorded final head, the block it names is not contradicted by one, and no
//!   executed inclusion of its transaction, nor its delivery's reference, is recorded on chain.
//! - A request's time and limits are the store's (`REQ-LM-1`, `REQ-LM-2`, `REQ-CV-2`): a service's
//!   transfer takes `created_at` from the store's clock, a deposit is accepted only within its
//!   route's minimum, venue minimum, maximum and window, and a conversion output only within the
//!   same limits.

mod common;

use bezent_store::login::{as_login, ensure_login, pool_options};
use common::*;
use sqlx::PgPool;

const PASSWORD: &str = "test-only-source-and-intake-guards-password";
const RESERVE: &str = "0xreserve";

/// A pool logged in as `name`, made a member of `role` and of nothing else.
async fn login(owner: &PgPool, name: &str, role: &str) -> PgPool {
    ensure_login(owner, name, role, PASSWORD)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    pool_options()
        .max_connections(1)
        .connect_with(as_login(&owner.connect_options(), name, PASSWORD))
        .await
        .unwrap_or_else(|e| panic!("log in as {name}: {e}"))
}

/// Runs `sql` in a transaction that is rolled back, so one check leaves nothing for the next.
async fn attempt(pool: &PgPool, sql: &str) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await.unwrap();
    let out = sqlx::raw_sql(sql).execute(&mut *tx).await.map(|_| ());
    tx.rollback().await.unwrap();
    out
}

/// The issuing network; two EVM origin networks (`origin-a` as chain 137, `origin-b` as 8453), each
/// with a reserve of `asset-a` and an admitted 6-decimal token; the asset's issuing asset; and the
/// deposit route of `asset-a` on `origin-a`: minimum 100, venue minimum 150, maximum 5000, and a
/// window of 5000 a day.
async fn declarations(pool: &PgPool) {
    exec(
        pool,
        &format!(
            "INSERT INTO networks (network, role, address_format, backend) VALUES \
               ('issuing', 'issuing', 'opaque', NULL), ('origin-a', 'origin', 'opaque', 'evm:137'), \
               ('origin-b', 'origin', 'opaque', 'evm:8453'); \
             INSERT INTO assets (asset, precision, assurance_class, issuing_asset) VALUES \
               ('asset-a', 6, 'public', 'issued-a'); \
             INSERT INTO admitted_tokens (network, token, asset, precision) VALUES \
               ('origin-a', 'token-a', 'asset-a', 6), ('origin-b', 'token-b', 'asset-a', 6); \
             INSERT INTO reserves (asset, network, address) VALUES \
               ('asset-a', 'origin-a', '{RESERVE}'), ('asset-a', 'origin-b', '{RESERVE}'); \
             INSERT INTO routes (asset, network, direction, minimum, maximum, window_limit, \
                 window_seconds, capacity, cutoffs, completion_budget_seconds, venue_minimum) \
             VALUES ('asset-a', 'origin-a', 'deposit', 100, 5000, 5000, 86400, 100, '[]', 3600, 150)"
        ),
    )
    .await;
}

// ---------------------------------------------------------------------------------------------
// A withdrawal is its redemption's.

/// The redemption the Kreivo endpoint records at (`issuing`, `block`, `\xcc`, log 0), executed or
/// not, naming `backend` and paying out to `payee`.
async fn redemption(pool: &PgPool, block: i64, kind: &str, executed: bool, backend: &str) {
    exec(
        pool,
        &format!(
            "INSERT INTO observations (network, block_number, block_hash, block_time, \
                 position_kind, position_index, token, amount, sender, on_chain_reference, \
                 executed, kind, detail) \
             VALUES ('issuing', {block}, '\\xcc', '{BLOCK_TIME}', 'log', 0, 'issued-a', 1000, \
                 'redeemer-1', '\\x55', {executed}, '{kind}', \
                 jsonb_build_object('event', CASE '{kind}' WHEN 'redemption' THEN 'Redeemed' \
                                                          ELSE 'Minted' END, \
                   'backend', '{backend}'::jsonb, \
                   'payout', jsonb_build_object('address', '0xpayee')))"
        ),
    )
    .await;
}

/// A withdrawal as the core makes it from the redemption at (`issuing`, 5, `\xcc`, log 0), with
/// `changes` in place of its fields.
fn withdrawal(changes: &[(&str, &str)]) -> String {
    let mut cols: Vec<(&str, &str)> = vec![
        ("bridge_reference", "'bz-w-1'"),
        ("request_reference", "'redemption:redeemer-1:0x55'"),
        ("kind", "'withdrawal'"),
        ("asset", "'asset-a'"),
        ("amount", "1000"),
        ("destination_network", "'origin-a'"),
        ("destination", "'0xpayee'"),
        ("state", "'Received'"),
        ("redeemer", "'redeemer-1'"),
        ("on_chain_reference", "'\\x55'"),
        (
            "destination_reference",
            "'\\x0505050505050505050505050505050505050505050505050505050505050505'",
        ),
        ("source_network", "'issuing'"),
        ("source_block_number", "5"),
        ("source_block_hash", "'\\xcc'"),
        ("source_position_kind", "'log'"),
        ("source_position_index", "0"),
    ];
    for (c, v) in changes {
        match cols.iter_mut().find(|(k, _)| k == c) {
            Some(x) => x.1 = v,
            None => cols.push((c, v)),
        }
    }
    let (names, values): (Vec<&str>, Vec<&str>) = cols.into_iter().unzip();
    format!(
        "INSERT INTO transfers ({}) VALUES ({})",
        names.join(", "),
        values.join(", ")
    )
}

/// The audit's scenario: the core's login inserts a withdrawal sourced from a final issuing-network
/// observation that is not a redemption, or from a redemption with another destination, and the
/// signer signs the payout because its bytes match the order. A withdrawal now names its
/// redemption's redeemer, reference, payout address, backend network, asset and amount, and nothing
/// else; the core's own withdrawal, made as `withdrawal_from` makes it, is taken.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_ot_1_req_ot_2_a_withdrawal_names_its_redemption_and_nothing_else(pool: PgPool) {
    declarations(&pool).await;
    let evm_137 = r#"{"kind": "evm", "chain_id": 137}"#;
    redemption(&pool, 5, "redemption", true, evm_137).await;
    redemption(&pool, 6, "mint", true, evm_137).await;
    redemption(
        &pool,
        7,
        "redemption",
        true,
        r#"{"kind": "attested", "id": 1}"#,
    )
    .await;
    redemption(&pool, 8, "redemption", false, evm_137).await;
    redemption(
        &pool,
        9,
        "redemption",
        true,
        r#"{"kind": "evm", "chain_id": "137"}"#,
    )
    .await;
    let core = login(&pool, "sig_core_for_tests", bezent_store::CORE_ROLE).await;

    attempt(&core, &withdrawal(&[]))
        .await
        .expect("the core's withdrawal from its redemption");

    for (changes, spec, what) in [
        (
            vec![("destination", "'0xattacker'")],
            "REQ-OT-1",
            "another destination",
        ),
        (
            vec![("destination_network", "'origin-b'")],
            "REQ-OT-1",
            "another destination network",
        ),
        (
            vec![("redeemer", "'redeemer-2'")],
            "REQ-OT-2",
            "another redeemer",
        ),
        (
            vec![("on_chain_reference", "'\\x56'")],
            "REQ-OT-2",
            "another on-chain reference",
        ),
        (vec![("amount", "999")], "REQ-OT-1", "another amount"),
        (
            vec![("source_block_number", "6")],
            "REQ-OT-1",
            "a final observation that is not a redemption",
        ),
        (
            vec![("source_block_number", "7")],
            "REQ-OT-1",
            "a redemption to an attested backend",
        ),
        (
            vec![("source_block_number", "8")],
            "REQ-OT-1",
            "a redemption that did not execute",
        ),
        (
            vec![("source_block_number", "9")],
            "REQ-OT-1",
            "a backend whose chain id is not a number",
        ),
        (
            vec![("source_block_number", "10")],
            "REQ-OT-1",
            "no observation at all",
        ),
    ] {
        let err = attempt(&core, &withdrawal(&changes))
            .await
            .expect_err(&format!("the core's login made a withdrawal with {what}"));
        assert_refusal(&err, spec, what);
    }
    assert!(
        !flag(
            &pool,
            "SELECT EXISTS (SELECT 1 FROM transfers WHERE kind = 'withdrawal')"
        )
        .await
    );

    // Taken once more, for good. Its reference cannot be moved off the redemption's by the one
    // column the core may update, but that refusal is the older write-once guard's (INV-2), not
    // this guard's: it is named, so the test says which guard it shows.
    sqlx::raw_sql(&withdrawal(&[]))
        .execute(&core)
        .await
        .expect("the core's withdrawal");
    let err = sqlx::raw_sql(
        "UPDATE transfers SET on_chain_reference = '\\x56' WHERE bridge_reference = 'bz-w-1'",
    )
    .execute(&core)
    .await
    .expect_err("the core moved a withdrawal's on-chain reference");
    assert_error_sqlstate(
        &err,
        bezent_store::REFUSAL_SQLSTATE,
        "a moved on-chain reference",
    );
    assert!(
        err.to_string().contains("write-once (INV-2)"),
        "the moved reference is refused by the write-once guard: {err}"
    );

    // The UPDATE arm of this guard itself. Every column it watches is held by an older guard once
    // set (0003, 0014), so the one path left is the first write of a column that is still NULL: a
    // withdrawal the owner recorded without its reference (a drill, a restore), whose reference the
    // core then sets, the one column it may update. The write-once guard lets that first write
    // through, so a refusal here can only be this guard's (REQ-OT-2): the reference must be the
    // redemption's.
    redemption(&pool, 11, "redemption", true, evm_137).await;
    exec(
        &pool,
        &withdrawal(&[
            ("bridge_reference", "'bz-w-null-ref'"),
            ("request_reference", "'redemption:redeemer-1:0x55:null-ref'"),
            ("on_chain_reference", "NULL"),
            (
                "destination_reference",
                "'\\x0707070707070707070707070707070707070707070707070707070707070707'",
            ),
            ("source_block_number", "11"),
        ]),
    )
    .await;
    let err = attempt(
        &core,
        "UPDATE transfers SET on_chain_reference = '\\x56' WHERE bridge_reference = 'bz-w-null-ref'",
    )
    .await
    .expect_err("the core set a withdrawal's reference to another than its redemption's");
    assert_refusal(
        &err,
        "REQ-OT-2",
        "a first reference that is not the redemption's",
    );
    assert!(
        !err.to_string().contains("INV-2"),
        "refused by the withdrawal guard, not the write-once one: {err}"
    );

    // The owner (drills, restores, NFR-7) is not held to it.
    exec(
        &pool,
        &withdrawal(&[
            ("bridge_reference", "'bz-w-restored'"),
            ("destination", "'0xrestored'"),
            ("on_chain_reference", "'\\x57'"),
            (
                "destination_reference",
                "'\\x0606060606060606060606060606060606060606060606060606060606060606'",
            ),
            ("source_block_number", "10"),
        ]),
    )
    .await;
    core.close().await;
}

// ---------------------------------------------------------------------------------------------
// A proof of non-execution rests on recorded chain facts.

/// The core's mint order on the issuing network carrying on-chain reference `\x<reference>`, its
/// preparation (lane `\x01`, nonce 0, valid from block 0 to 5), its signing intent and the signed
/// transaction, as the owner records them. The signed transaction's id.
async fn signed(pool: &PgPool, reference: &str) -> i64 {
    let one = |sql: String| async move {
        sqlx::query_scalar::<_, i64>(&sql)
            .fetch_one(pool)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"))
    };
    let order = one(format!(
        "INSERT INTO intents (network, purpose, on_chain_reference, payload) \
         VALUES ('issuing', 'mint', '\\x{reference}', '{{\"order\": {{}}, \"amount\": \"1\"}}') \
         RETURNING id"
    ))
    .await;
    let prepared = one(format!(
        "INSERT INTO prepared_transactions (order_intent_id, attempt, network, lane, key_id, \
           nonce, valid_from_block, valid_until_block, checkpoint_hash, call, signing_payload, \
           message, dry_run_block_number, dry_run_block_hash, dry_run_passed, dry_run) \
         VALUES ({order}, 1, 'issuing', '\\x01', 'k', 0, 0, 5, '\\x01', '\\x{reference}', \
           '\\x{reference}', '\\x{reference}', 0, '\\x01', true, '{{}}') RETURNING id"
    ))
    .await;
    let signing = one(format!(
        "INSERT INTO intents (network, purpose, on_chain_reference, payload) \
         VALUES ('issuing', 'mint', '\\x{reference}', \
           '{{\"message\": \"0x{reference}\", \"amount\": \"1\", \"prepared\": {prepared}}}') \
         RETURNING id"
    ))
    .await;
    one(format!(
        "INSERT INTO signed_transactions (intent_id, attempt, bytes, tx_hash) \
         VALUES ({signing}, 1, '\\x{reference}', '\\x{reference}') RETURNING id"
    ))
    .await
}

/// A `nonce-unconsumed` proof of signed transaction `signed`, at the final point (`issuing`,
/// `block`, `\x<hash>`).
fn unconsumed(signed: i64, block: i64, hash: &str) -> String {
    format!(
        "INSERT INTO non_execution_proofs (signed_transaction_id, network, signer, nonce, \
           valid_from_block, valid_until_block, final_block_number, final_block_hash, \
           nonce_at_final, kind) \
         VALUES ({signed}, 'issuing', '\\x01', 0, 0, 5, {block}, '\\x{hash}', 0, 'nonce-unconsumed')"
    )
}

/// A `nonce-consumed-by-other` proof of `signed`: the nonce consumed at (`issuing`, `at`,
/// `\x<at_hash>`), final at (`issuing`, 10, `\x0a`).
fn consumed(signed: i64, at: i64, at_hash: &str) -> String {
    format!(
        "INSERT INTO non_execution_proofs (signed_transaction_id, network, signer, nonce, \
           valid_from_block, valid_until_block, final_block_number, final_block_hash, \
           nonce_at_final, kind, at_block_number, at_block_hash) \
         VALUES ({signed}, 'issuing', '\\x01', 0, 0, 5, 10, '\\x0a', 1, 'nonce-consumed-by-other', \
           {at}, '\\x{at_hash}')"
    )
}

async fn head(pool: &PgPool, block: i64, hash: &str) {
    exec(
        pool,
        &format!(
            "INSERT INTO final_heads (network, block_number, block_hash, block_time) \
             VALUES ('issuing', {block}, '\\x{hash}', '{BLOCK_TIME}')"
        ),
    )
    .await;
}

/// The endpoint's record of signed transaction `signed` included at (`issuing`, `block`,
/// `\x<hash>`, transaction 0), executed or not.
async fn inclusion(pool: &PgPool, signed: i64, block: i64, hash: &str, executed: bool) -> i64 {
    sqlx::query_scalar(&format!(
        "INSERT INTO observations (network, block_number, block_hash, block_time, position_kind, \
           position_index, executed, kind, detail) \
         VALUES ('issuing', {block}, '\\x{hash}', '{BLOCK_TIME}', 'transaction', 0, {executed}, \
           'transaction', jsonb_build_object('signed_transaction', '{signed}')) RETURNING id"
    ))
    .fetch_one(pool)
    .await
    .expect("the inclusion")
}

/// The audit's scenario: one endpoint login is the sole authority for a proof. It let a payout
/// execute, then recorded `nonce-unconsumed` at a final point no head records, so the redeemer was
/// paid and re-minted. A proof now rests on a recorded final head, names no block a head
/// contradicts, and is refused once an executed inclusion of its transaction is recorded; the
/// endpoint's own proof (head first, no inclusion) is taken.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_nx_1_req_nx_2_a_proof_rests_on_a_recorded_head_and_no_executed_inclusion(
    pool: PgPool,
) {
    declarations(&pool).await;
    let tx = signed(&pool, "01").await;
    let endpoint = login(
        &pool,
        "sig_kreivo_endpoint_for_tests",
        bezent_store::KREIVO_ENDPOINT_ROLE,
    )
    .await;

    // No head at its final point, then a head of another hash at that height.
    let err = attempt(&endpoint, &unconsumed(tx, 10, "0a"))
        .await
        .expect_err("a proof at a final point no head records");
    assert_refusal(&err, "REQ-NX-2", "no head");
    head(&pool, 10, "0a").await;
    let err = attempt(&endpoint, &unconsumed(tx, 10, "0b"))
        .await
        .expect_err("a proof at a final point of another hash");
    assert_refusal(&err, "REQ-NX-2", "another head");
    // The endpoint's own: the head recorded first.
    attempt(&endpoint, &unconsumed(tx, 10, "0a"))
        .await
        .expect("the endpoint's proof at a recorded head");

    // The block it names must not be contradicted by a final head at that height.
    head(&pool, 7, "07").await;
    let err = attempt(&endpoint, &consumed(tx, 7, "08"))
        .await
        .expect_err("a proof naming a block off the final chain");
    assert_refusal(&err, "REQ-NX-2", "a block off the final chain");
    attempt(&endpoint, &consumed(tx, 7, "07"))
        .await
        .expect("a proof naming the final block");

    // An inclusion that did not execute (a refusal) blocks nothing; an executed one does, until it
    // is withdrawn.
    inclusion(&pool, tx, 3, "03", false).await;
    attempt(&endpoint, &unconsumed(tx, 10, "0a"))
        .await
        .expect("an inclusion that did not execute");
    let executed = inclusion(&pool, tx, 4, "04", true).await;
    let err = attempt(&endpoint, &unconsumed(tx, 10, "0a"))
        .await
        .expect_err("a proof of a transaction recorded executed");
    assert_refusal(&err, "REQ-NX-1", "an executed inclusion");
    exec(
        &pool,
        &format!(
            "INSERT INTO observation_outcomes (observation_id, outcome, final_block_number, \
               final_block_hash) VALUES ({executed}, 'withdrawn', 10, '\\x0a')"
        ),
    )
    .await;
    attempt(&endpoint, &unconsumed(tx, 10, "0a"))
        .await
        .expect("an executed inclusion withdrawn");

    // The owner (drills, restores) is not held to it.
    exec(&pool, &unconsumed(tx, 99, "99")).await;
    endpoint.close().await;
}

/// A delivery whose reference is on chain is never proven not executed: the store refuses what each
/// endpoint already refuses (the Kreivo endpoint's single-use check, the EVM endpoint's
/// `disagrees`, the sidecar driver's `include` check), unless the observation is withdrawn.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_nx_1_inv_8_a_delivery_whose_reference_is_on_chain_is_never_proven_not_executed(
    pool: PgPool,
) {
    declarations(&pool).await;
    let tx = signed(&pool, "02").await;
    let other = signed(&pool, "03").await;
    head(&pool, 10, "0a").await;
    let endpoint = login(
        &pool,
        "sig_kreivo_endpoint_ref_for_tests",
        bezent_store::KREIVO_ENDPOINT_ROLE,
    )
    .await;
    let minted: i64 = sqlx::query_scalar(&format!(
        "INSERT INTO observations (network, block_number, block_hash, block_time, position_kind, \
           position_index, token, amount, recipient, on_chain_reference, executed, kind, detail) \
         VALUES ('issuing', 4, '\\x04', '{BLOCK_TIME}', 'log', 0, 'issued-a', 1, 'dest-1', '\\x02', \
           TRUE, 'mint', '{{\"event\": \"Minted\"}}') RETURNING id"
    ))
    .fetch_one(&pool)
    .await
    .unwrap();
    let err = attempt(&endpoint, &unconsumed(tx, 10, "0a"))
        .await
        .expect_err("a proof of a delivery whose reference is on chain");
    assert_refusal(&err, "REQ-NX-1", "a reference on chain");
    // Another delivery's reference blocks nothing.
    attempt(&endpoint, &unconsumed(other, 10, "0a"))
        .await
        .expect("another delivery");
    exec(
        &pool,
        &format!(
            "INSERT INTO observation_outcomes (observation_id, outcome, final_block_number, \
               final_block_hash) VALUES ({minted}, 'withdrawn', 10, '\\x0a')"
        ),
    )
    .await;
    sqlx::raw_sql(&unconsumed(tx, 10, "0a"))
        .execute(&endpoint)
        .await
        .expect("its reference withdrawn from the chain");
    endpoint.close().await;
}

// ---------------------------------------------------------------------------------------------
// A request's time and limits are the store's.

/// Arrivals at the reserve on `network`, at block 10, log `index`, of `amount` each (not final: a
/// request binds them in Received).
async fn arrivals(pool: &PgPool, network: &str, token: &str, amounts: &[(i64, u64)]) {
    for (index, amount) in amounts {
        exec(
            pool,
            &format!(
                "INSERT INTO observations (network, block_number, block_hash, block_time, \
                   position_kind, position_index, token, amount, sender, recipient, executed, kind) \
                 VALUES ('{network}', 10, '\\xaa', '{BLOCK_TIME}', 'log', {index}, '{token}', \
                   {amount}, '0xsender', '{RESERVE}', TRUE, 'arrival')"
            ),
        )
        .await;
    }
}

/// A deposit request bound to the arrival at (`network`, 10, log `index`), as the ingress inserts it
/// (`Received`), with `created_at` as the insert says when `created` is given.
fn bound(reference: &str, network: &str, index: i64, amount: u64, created: Option<&str>) -> String {
    let (column, value) = match created {
        Some(at) => (", created_at", format!(", '{at}'")),
        None => ("", String::new()),
    };
    format!(
        "INSERT INTO transfers (bridge_reference, request_reference, kind, asset, amount, \
             destination_network, destination, state, source_network, source_block_number, \
             source_block_hash, source_position_kind, source_position_index{column}) \
         VALUES ('{reference}', 'req-{reference}', 'deposit', 'asset-a', {amount}, 'issuing', \
             'dest-1', 'Received', '{network}', 10, '\\xaa', 'log', {index}{value})"
    )
}

fn decide(reference: &str, to: &str, error: &str) -> String {
    format!(
        "INSERT INTO transitions (transfer_id, from_state, to_state, error) \
         SELECT id, 'Received', '{to}', {error} FROM transfers WHERE bridge_reference = '{reference}'"
    )
}

/// Back-dated inserts escaped bezent's own window: `created_at` had only a default. A transfer a
/// service inserts now takes the store's clock, whatever the insert says; the owner's (a restore)
/// keeps what it says.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_lm_1_a_services_transfer_takes_the_stores_clock(pool: PgPool) {
    declarations(&pool).await;
    arrivals(&pool, "origin-a", "token-a", &[(0, 1000), (1, 1000)]).await;
    let ingress = login(
        &pool,
        "sig_ingress_clock_for_tests",
        bezent_store::INGRESS_ROLE,
    )
    .await;
    sqlx::raw_sql(&bound(
        "bz-d-old",
        "origin-a",
        0,
        1000,
        Some("2020-01-01T00:00:00Z"),
    ))
    .execute(&ingress)
    .await
    .expect("the ingress's insert");
    assert!(
        flag(
            &pool,
            "SELECT created_at > now() - interval '1 hour' FROM transfers \
             WHERE bridge_reference = 'bz-d-old'"
        )
        .await,
        "a service's back-dated insert kept its date"
    );
    exec(
        &pool,
        &bound(
            "bz-d-restored",
            "origin-a",
            1,
            1000,
            Some("2020-01-01T00:00:00Z"),
        ),
    )
    .await;
    assert_eq!(
        text(
            &pool,
            "SELECT to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD') FROM transfers \
             WHERE bridge_reference = 'bz-d-restored'"
        )
        .await,
        "2020-01-01"
    );
    ingress.close().await;
}

/// Minimum, maximum and window were enforced only in the ingress's code. A deposit is now accepted
/// out of Received only within its route's minimum, venue minimum and maximum, on a declared route,
/// and while the window holds it (a back-dated insert included). The ingress's own decisions pass:
/// within the limits it accepts, outside them it refuses, as before.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_lm_1_req_lm_2_a_deposit_is_accepted_only_within_its_routes_limits(pool: PgPool) {
    declarations(&pool).await;
    arrivals(
        &pool,
        "origin-a",
        "token-a",
        &[
            (0, 99),
            (1, 120),
            (2, 5001),
            (3, 2000),
            (4, 2000),
            (5, 2000),
            (6, 1000),
        ],
    )
    .await;
    arrivals(&pool, "origin-b", "token-b", &[(0, 1000)]).await;
    let ingress = login(
        &pool,
        "sig_ingress_limits_for_tests",
        bezent_store::INGRESS_ROLE,
    )
    .await;
    let take = |sql: String| {
        let ingress = ingress.clone();
        async move {
            sqlx::raw_sql(&sql)
                .execute(&ingress)
                .await
                .unwrap_or_else(|e| panic!("{sql}: {e}"));
        }
    };

    for (reference, network, index, amount, error) in [
        ("bz-d-under", "origin-a", 0, 99, "ERR-BelowMinimum"),
        ("bz-d-venue", "origin-a", 1, 120, "ERR-BelowMinimum"),
        ("bz-d-over", "origin-a", 2, 5001, "ERR-AboveMaximum"),
        ("bz-d-unrouted", "origin-b", 0, 1000, "ERR-UnknownRoute"),
    ] {
        take(bound(reference, network, index, amount, None)).await;
        let err = attempt(&ingress, &decide(reference, "Accepted", "NULL"))
            .await
            .expect_err(&format!("{reference} accepted"));
        assert_refusal(&err, error, reference);
        assert_refusal(&err, "REQ-LM-1", reference);
        // The ingress's own decision, a refusal with the route's error, is recorded as before.
        take(decide(reference, "Refused", &format!("'{error}'"))).await;
    }

    // The window: 5000 a day. Two of 2000 fit, the second inserted back-dated; a third does not.
    take(bound("bz-d-w1", "origin-a", 3, 2000, None)).await;
    take(decide("bz-d-w1", "Accepted", "NULL")).await;
    take(bound(
        "bz-d-w2",
        "origin-a",
        4,
        2000,
        Some("2020-01-01T00:00:00Z"),
    ))
    .await;
    take(decide("bz-d-w2", "Accepted", "NULL")).await;
    take(bound("bz-d-w3", "origin-a", 5, 2000, None)).await;
    let err = attempt(&ingress, &decide("bz-d-w3", "Accepted", "NULL"))
        .await
        .expect_err("a deposit past the window accepted");
    assert_refusal(&err, "ERR-WindowExceeded", "past the window");
    take(decide("bz-d-w3", "Refused", "'ERR-WindowExceeded'")).await;
    // What is left (1000) still takes one that fits.
    take(bound("bz-d-w4", "origin-a", 6, 1000, None)).await;
    take(decide("bz-d-w4", "Accepted", "NULL")).await;
    assert_eq!(
        text(
            &pool,
            "SELECT string_agg(bridge_reference || ':' || state, ',' ORDER BY id) FROM transfers"
        )
        .await,
        "bz-d-under:Refused,bz-d-venue:Refused,bz-d-over:Refused,bz-d-unrouted:Refused,\
         bz-d-w1:Accepted,bz-d-w2:Accepted,bz-d-w3:Refused,bz-d-w4:Accepted"
    );
    ingress.close().await;
}

/// The owner (drills, restores) is not held to the route's limits.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_lm_1_the_owner_is_not_held_to_the_routes_limits(pool: PgPool) {
    declarations(&pool).await;
    arrivals(&pool, "origin-a", "token-a", &[(0, 5001)]).await;
    exec(&pool, &bound("bz-d-restored", "origin-a", 0, 5001, None)).await;
    exec(&pool, &decide("bz-d-restored", "Accepted", "NULL")).await;
}

// The conversion of a deposit (REQ-CV-2): the output's amount is held to the route as well.

/// An executed movement at (`origin-a`, `block`, log `index`), final at `block + 20`.
async fn observed(pool: &PgPool, block: i64, index: i64, kind: &str, token: &str, amount: u64) {
    let sender = if kind == "conversion_output" {
        "0xpool"
    } else {
        "0xfunder"
    };
    exec(
        pool,
        &format!(
            "INSERT INTO observations (network, block_number, block_hash, block_time, \
               position_kind, position_index, token, amount, sender, recipient, executed, kind) \
             VALUES ('origin-a', {block}, decode(lpad(to_hex({block}), 2, '0'), 'hex'), \
               '{BLOCK_TIME}', 'log', {index}, '{token}', {amount}, '{sender}', '{RESERVE}', TRUE, \
               '{kind}'); \
             INSERT INTO final_heads (network, block_number, block_hash, block_time) \
               VALUES ('origin-a', {block} + 20, '\\xff', '{BLOCK_TIME}') ON CONFLICT DO NOTHING; \
             INSERT INTO observation_outcomes (observation_id, outcome, final_block_number, \
               final_block_hash) \
               SELECT id, 'final', {block} + 20, '\\xff' FROM observations \
               WHERE network = 'origin-a' AND block_number = {block} AND position_index = {index}"
        ),
    )
    .await;
}

/// A request of `swaps`, as the ingress records one; its id.
async fn request(pool: &PgPool, reference: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO intake (request_reference, requester, kind, body, body_digest) \
         VALUES ($1, 'swaps', 'deposit', '{}', '\\x01') RETURNING id",
    )
    .bind(reference)
    .fetch_one(pool)
    .await
    .expect("intake")
}

/// The deposit `swaps` requested for the convertible arrival at (`origin-a`, `block`, log 0), at
/// Source-Final holding CND-AwaitingConversion (as the owner records it). Its id.
async fn awaiting(pool: &PgPool, reference: &str, block: i64) -> i64 {
    let intake = request(pool, reference).await;
    let id: i64 = sqlx::query_scalar(&format!(
        "INSERT INTO transfers (bridge_reference, request_reference, kind, asset, amount, \
             destination_network, destination, state, source_network, source_block_number, \
             source_block_hash, source_position_kind, source_position_index) \
         SELECT 'bz-d-{reference}', '{reference}', 'deposit', 'asset-a', amount, 'issuing', \
             'dest-1', 'Received', network, block_number, block_hash, 'log', 0 \
         FROM observations WHERE network = 'origin-a' AND block_number = {block} \
           AND position_index = 0 RETURNING id"
    ))
    .fetch_one(pool)
    .await
    .expect("the deposit naming a convertible arrival");
    exec(
        pool,
        &format!(
            "INSERT INTO intake_answers (intake_id, transfer_id, bridge_reference) \
               VALUES ({intake}, {id}, 'bz-d-{reference}'); \
             INSERT INTO transitions (transfer_id, from_state, to_state) \
               VALUES ({id}, 'Received', 'Accepted'); \
             INSERT INTO transitions (transfer_id, from_state, to_state, condition, network, \
                 block_number, block_hash, block_time) \
               VALUES ({id}, 'Accepted', 'Source-Final', 'CND-AwaitingConversion', 'origin-a', \
                 {block} + 20, '\\xff', '{BLOCK_TIME}')"
        ),
    )
    .await;
    id
}

/// `deposit_conversion_record()` for deposit `id`, in a new request, naming the output at
/// (`origin-a`, `block`, log 2).
async fn convert(owner: &PgPool, ingress: &PgPool, id: i64, block: i64) -> Result<(), sqlx::Error> {
    let intake = request(owner, &format!("conv-{block}")).await;
    sqlx::query(
        "SELECT deposit_conversion_record($1, $2, 'origin-a', $3, \
             decode(lpad(to_hex($3), 2, '0'), 'hex'), 'log', 2)",
    )
    .bind(id)
    .bind(intake)
    .bind(block)
    .execute(ingress)
    .await
    .map(|_| ())
}

/// `REQ-CV-2`, `REQ-LM-1`: the output a request names for a deposit is within the route's minimum,
/// venue minimum and maximum, and fits in the window in place of the deposit's own amount; the
/// ingress's own conversion within them is taken.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_cv_2_req_lm_1_a_conversion_output_is_held_to_its_routes_limits(pool: PgPool) {
    declarations(&pool).await;
    observed(&pool, 10, 0, "convertible_arrival", "convertible-a", 1000).await;
    observed(&pool, 11, 0, "convertible_arrival", "convertible-a", 3500).await;
    for (block, amount) in [(12, 99), (13, 120), (14, 5001), (15, 1600), (16, 1400)] {
        observed(&pool, block, 2, "conversion_output", "token-a", amount).await;
    }
    let id = awaiting(&pool, "dep-1", 10).await;
    awaiting(&pool, "dep-2", 11).await;
    let ingress = login(
        &pool,
        "sig_ingress_conv_for_tests",
        bezent_store::INGRESS_ROLE,
    )
    .await;

    // The window has used 4500 (both deposits); the output replaces the deposit's own 1000.
    for (block, error) in [
        (12, "ERR-BelowMinimum"),
        (13, "ERR-BelowMinimum"),
        (14, "ERR-AboveMaximum"),
        (15, "ERR-WindowExceeded"),
    ] {
        let err = convert(&pool, &ingress, id, block)
            .await
            .expect_err(&format!("the output at block {block}"));
        assert_refusal(&err, error, &format!("the output at block {block}"));
        assert_refusal(&err, "REQ-CV-2", &format!("the output at block {block}"));
    }
    convert(&pool, &ingress, id, 16)
        .await
        .expect("an output within the route's limits");
    assert_eq!(
        text(
            &pool,
            &format!("SELECT amount::text FROM transfers WHERE id = {id}")
        )
        .await,
        "1400"
    );
    ingress.close().await;
}
