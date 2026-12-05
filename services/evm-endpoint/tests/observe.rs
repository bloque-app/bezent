// Copyright (c) 2026 Pagos Cube LLC
// SPDX-License-Identifier: GPL-3.0-or-later
//! T-009-02, T-009-03, T-009-05: the finalized-range follower, gaps and reorgs; arrivals,
//! convertibles and conversions at the vault; payout legs and reference pairing (`REQ-OB-*`,
//! `REQ-IN-*`, `REQ-CV-2`, `REQ-CV-4`, `AC-A2.1`–`AC-A2.3`, `AC-D2.3`, `AC-C1.3`, `INV-10`,
//! `INV-14`; PLAN `DEC-8`, `DEC-12`).

mod common;

use std::time::{Duration, Instant};

use alloy::primitives::{Address, B256, U256};
use bezent_evm_endpoint::evm;
use bezent_evm_endpoint::observe::Step;
use bezent_evm_endpoint::rpc::mock::MockChain;
use common::{
    CHAIN_ID, Fixture, NETWORK, contracts, delivery, depositor, payout_logs, pool_address,
    transfer_log, usdc, usdt0, vault,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

type Row = (
    i64,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<Vec<u8>>,
    serde_json::Value,
);

async fn observations(f: &Fixture) -> Vec<Row> {
    sqlx::query_as(
        "SELECT block_number, detail ->> 'event', token, amount::text, sender, recipient, \
           on_chain_reference, detail FROM observations \
         WHERE network = 'polygon' AND position_kind = 'log' ORDER BY block_number, position_index",
    )
    .fetch_all(&f.admin)
    .await
    .unwrap()
}

/// Steps the follower to the final point, the other tokens' stream after each step (the loop runs
/// it after the payouts and the proofs, GHSA-36gm-47hq-pfx7).
async fn caught_up(f: &Fixture) -> Step {
    loop {
        let step = f.follower().step().await.unwrap();
        other(f).await;
        match step {
            Step::Read { .. } => continue,
            other => return other,
        }
    }
}

/// One pass of the other tokens' stream, with the default budget and tries.
async fn other(f: &Fixture) {
    f.follower()
        .step_other(Duration::from_secs(20), 24)
        .await
        .unwrap();
}

fn tx(n: u8) -> B256 {
    B256::repeat_byte(n)
}

/// An arrival of `amount` USDC from the depositor, in a new block.
fn arrive(c: &MockChain, amount: u64) -> u64 {
    let h = c.mine();
    transfer_log(
        c,
        h.number,
        3,
        tx(h.number as u8),
        usdc(),
        depositor(),
        vault(),
        U256::from(amount),
    );
    h.number
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn inv_10_req_in_1_an_arrival_is_recorded_once_at_its_coordinate_with_its_final_point(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let f = Fixture::new(pool, connect, 3).await;
    let block = arrive(&f.chain, 700);
    f.advance(2);
    assert_eq!(caught_up(&f).await, Step::CaughtUp { watermark: 5 });
    // A second look records nothing twice (INV-10).
    assert_eq!(caught_up(&f).await, Step::CaughtUp { watermark: 5 });
    let rows = observations(&f).await;
    assert_eq!(rows.len(), 1);
    let (n, event, token, amount, sender, recipient, reference, _) = &rows[0];
    assert_eq!(u64::try_from(*n).unwrap(), block);
    assert_eq!(event.as_deref(), Some("Arrival"));
    assert_eq!(token.as_deref(), Some(usdc().to_string().as_str()));
    assert_eq!(amount.as_deref(), Some("700"));
    assert_eq!(sender.as_deref(), Some(depositor().to_string().as_str()));
    // The reserve's spelling in the store, so a deposit request binds it (REQ-IN-3).
    assert_eq!(recipient.as_deref(), Some(common::vault_text().as_str()));
    assert!(reference.is_none());
    // Final as observed, at a recorded final head with the same hash (REQ-OB-2).
    let finals = f
        .count(
            "SELECT count(*) FROM observation_outcomes x JOIN observations o ON o.id = x.observation_id \
             JOIN final_heads h ON h.network = o.network AND h.block_number = x.final_block_number \
               AND h.block_hash = x.final_block_hash \
             WHERE x.outcome = 'final' AND x.final_block_number >= o.block_number",
        )
        .await;
    assert_eq!(finals, 1);
    // The coordinate: block, its hash, the log index.
    let index = f
        .count("SELECT position_index FROM observations WHERE position_kind = 'log'")
        .await;
    assert_eq!(index, 3);
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ac_a2_1_an_arrival_above_the_final_point_is_not_recorded(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let f = Fixture::new(pool, connect, 3).await;
    let block = arrive(&f.chain, 700);
    f.chain.mine();
    // Not final yet: the finalized head is still block 2.
    assert_eq!(caught_up(&f).await, Step::CaughtUp { watermark: 2 });
    assert!(observations(&f).await.is_empty());
    f.chain.finalize(block);
    assert_eq!(caught_up(&f).await, Step::CaughtUp { watermark: block });
    assert_eq!(observations(&f).await.len(), 1);
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ac_a2_3_an_arrival_in_a_block_replaced_before_finality_is_never_recorded(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let f = Fixture::new(pool, connect, 3).await;
    let block = arrive(&f.chain, 700);
    caught_up(&f).await;
    // The block is replaced before finality: its arrival is gone.
    f.chain.drop_logs(block);
    f.chain.replace(block);
    f.chain.finalize(block);
    assert_eq!(caught_up(&f).await, Step::CaughtUp { watermark: block });
    assert!(observations(&f).await.is_empty());
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_ob_2_a_log_with_another_hash_than_the_final_block_is_a_gap(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let f = Fixture::new(pool, connect, 3).await;
    let block = arrive(&f.chain, 700);
    f.chain.finalize(block);
    // Both providers serve the log with the hash of a block that is not the final one.
    f.chain.set_log_hash(block, B256::repeat_byte(0xee));
    let Step::Gap {
        first,
        last,
        reason,
    } = caught_up(&f).await
    else {
        panic!("not a gap");
    };
    // A log at another hash is no size limit: the range is a gap at once, not read in halves
    // (GHSA-36gm-47hq-pfx7, review finding 5).
    assert_eq!((first, last), (1, block));
    assert!(reason.contains("REQ-OB-2"), "{reason}");
    assert!(observations(&f).await.is_empty());
    // The provider recovers: the gap is filled, the arrival recorded at the final hash.
    let good = f.chain.header_at(block).hash;
    f.chain.set_log_hash(block, good);
    assert_eq!(caught_up(&f).await, Step::CaughtUp { watermark: block });
    assert_eq!(observations(&f).await.len(), 1);
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ac_d2_3_a_range_that_cannot_be_read_is_a_visible_gap_filled_before_moving_on(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let f = Fixture::new(pool, connect, 3).await;
    for _ in 0..6 {
        f.chain.mine();
    }
    let block = arrive(&f.chain, 900);
    f.chain.finalize(block);
    f.chain.fail_logs(Some("upstream timeout"));
    let Step::Gap { first, last, .. } = caught_up(&f).await else {
        panic!("not a gap");
    };
    // A timeout is no size limit: the range is a gap at once, not read in halves
    // (GHSA-36gm-47hq-pfx7, review finding 5).
    assert_eq!((first, last), (1, 4));
    // The gap is visible and open; nothing past it was read.
    let open = f
        .count("SELECT count(*) FROM observation_gaps WHERE NOT filled")
        .await;
    assert_eq!(open, 1);
    let watermark = f
        .count("SELECT coalesce(max(watermark), 0) FROM observation_watermarks")
        .await;
    assert_eq!(watermark, 0);
    // The same gap is recorded once.
    caught_up(&f).await;
    assert_eq!(
        f.count("SELECT count(*) FROM observation_ranges WHERE outcome = 'gap'")
            .await,
        1
    );
    // Filled from history before anything after it.
    f.chain.fail_logs(None);
    assert_eq!(caught_up(&f).await, Step::CaughtUp { watermark: block });
    assert_eq!(
        f.count("SELECT count(*) FROM observation_gaps WHERE NOT filled")
            .await,
        0
    );
    assert_eq!(observations(&f).await.len(), 1);
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn dec_12_providers_that_disagree_on_a_range_record_a_gap_never_an_arrival(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let a = MockChain::new(CHAIN_ID, 3);
    let b = a.fork();
    // Only provider a reports the arrival; the block hashes agree.
    let h = a.mine();
    b.mine();
    let shared = a.header_at(h.number);
    b.replace_with(shared);
    transfer_log(
        &a,
        h.number,
        0,
        tx(1),
        usdc(),
        depositor(),
        vault(),
        U256::from(5),
    );
    a.finalize(h.number);
    b.finalize(h.number);
    let f = Fixture::with_chains(pool, connect, a, b).await;
    let Step::Gap { reason, .. } = caught_up(&f).await else {
        panic!("not a gap");
    };
    assert!(reason.contains("DEC-12"), "{reason}");
    assert!(observations(&f).await.is_empty());
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_cv_4_req_cv_2_convertibles_are_itemised_and_conversions_carry_both_amounts(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let f = Fixture::new(pool, connect, 3).await;
    // A USDT0 arrival: itemised, never reserve (REQ-CV-4).
    let h = f.chain.mine();
    transfer_log(
        &f.chain,
        h.number,
        0,
        tx(1),
        usdt0(),
        depositor(),
        vault(),
        U256::from(1_000),
    );
    // Swaps' conversion under its role: the pool pays USDC to the vault, the vault pays the pool
    // USDT0, in one transaction (REQ-CV-2).
    let h2 = f.chain.mine();
    transfer_log(
        &f.chain,
        h2.number,
        4,
        tx(2),
        usdc(),
        pool_address(),
        vault(),
        U256::from(998),
    );
    transfer_log(
        &f.chain,
        h2.number,
        5,
        tx(2),
        usdt0(),
        vault(),
        pool_address(),
        U256::from(1_000),
    );
    f.chain.finalize(h2.number);
    caught_up(&f).await;
    let rows = observations(&f).await;
    let events: Vec<_> = rows.iter().map(|r| r.1.clone().unwrap()).collect();
    assert_eq!(
        events,
        ["ConvertibleArrival", "Conversion", "ConversionInput"]
    );
    let conversion = &rows[1];
    assert_eq!(conversion.3.as_deref(), Some("998"));
    assert_eq!(conversion.7["conversion"]["amount_in"], "1000");
    assert_eq!(conversion.7["conversion"]["token_in"], usdt0().to_string());
    assert_eq!(conversion.7["conversion"]["log_index_in"], 5);
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_in_6_other_arrivals_are_recorded_unassociated_and_never_stop_the_follower(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let f = Fixture::new(pool, connect, 3).await;
    let h = f.chain.mine();
    let spam = Address::repeat_byte(0x5a);
    // A token nobody admitted, with an amount past u128, and an ERC-721 transfer to the vault.
    transfer_log(
        &f.chain,
        h.number,
        0,
        tx(1),
        spam,
        depositor(),
        vault(),
        U256::MAX,
    );
    f.chain.log(
        h.number,
        1,
        tx(1),
        1,
        spam,
        vec![
            evm::TRANSFER_TOPIC,
            depositor().into_word(),
            vault().into_word(),
            B256::with_last_byte(7),
        ],
        vec![],
    );
    f.chain.finalize(h.number);
    assert_eq!(
        caught_up(&f).await,
        Step::CaughtUp {
            watermark: h.number
        }
    );
    let rows = observations(&f).await;
    assert_eq!(rows[0].1.as_deref(), Some("OtherArrival"));
    assert_eq!(rows[0].3, None);
    assert_eq!(rows[0].7["amount_text"], U256::MAX.to_string());
    assert_eq!(rows[1].1.as_deref(), Some("UndecodedTransfer"));
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ac_c1_3_inv_14_a_payout_leg_carries_its_reference_token_sender_and_recipient(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let f = Fixture::new(pool, connect, 3).await;
    let h = f.chain.mine();
    let d = delivery(B256::repeat_byte(0x77), 250);
    payout_logs(&f.chain, h.number, tx(9), &d);
    f.chain.finalize(h.number);
    caught_up(&f).await;
    let rows = observations(&f).await;
    assert_eq!(
        rows.len(),
        1,
        "the paired reference is the payout's, not its own"
    );
    let (_, event, token, amount, sender, recipient, reference, detail) = &rows[0];
    assert_eq!(event.as_deref(), Some("Payout"));
    assert_eq!(token.as_deref(), Some(usdc().to_string().as_str()));
    assert_eq!(amount.as_deref(), Some("250"));
    assert_eq!(sender.as_deref(), Some(common::vault_text().as_str()));
    assert_eq!(recipient.as_deref(), Some(d.to.to_string().as_str()));
    assert_eq!(reference.as_deref(), Some(d.reference.as_slice()));
    assert_eq!(detail["tx_hash"], serde_json::json!(tx(9)));
    assert_eq!(detail["reference_log_index"], 1);
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn t_009_05_self_zero_bare_emit_and_unpaired_transfers_are_not_payouts(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let f = Fixture::new(pool, connect, 3).await;
    let emitter = contracts().emitter;
    let reference = |n: u8| vec![evm::REFERENCE_TOPIC, B256::repeat_byte(n)];
    let h = f.chain.mine();
    let n = h.number;
    // A transfer to the vault itself, then its reference.
    transfer_log(
        &f.chain,
        n,
        0,
        tx(1),
        usdc(),
        vault(),
        vault(),
        U256::from(5),
    );
    f.chain.log(n, 1, tx(1), 1, emitter, reference(1), vec![]);
    // A zero transfer, then its reference.
    transfer_log(
        &f.chain,
        n,
        2,
        tx(2),
        usdc(),
        vault(),
        common::beneficiary(),
        U256::ZERO,
    );
    f.chain.log(n, 3, tx(2), 2, emitter, reference(2), vec![]);
    // A bare emit, by anyone.
    f.chain.log(n, 4, tx(3), 3, emitter, reference(3), vec![]);
    // A transfer whose reference is not the next log of its transaction.
    transfer_log(
        &f.chain,
        n,
        5,
        tx(4),
        usdc(),
        vault(),
        common::beneficiary(),
        U256::from(9),
    );
    f.chain.log(n, 7, tx(4), 4, emitter, reference(4), vec![]);
    // A reference in another transaction right after a transfer.
    transfer_log(
        &f.chain,
        n,
        8,
        tx(5),
        usdc(),
        vault(),
        common::beneficiary(),
        U256::from(9),
    );
    f.chain.log(n, 9, tx(6), 6, emitter, reference(5), vec![]);
    f.chain.finalize(n);
    caught_up(&f).await;
    let events: Vec<_> = observations(&f)
        .await
        .into_iter()
        .map(|r| r.1.unwrap())
        .collect();
    assert!(!events.iter().any(|e| e == "Payout"), "{events:?}");
    // Nothing a deposit could bind: no admitted token received by the reserve (INV-6).
    let bindable = f
        .count(&format!(
            "SELECT count(*) FROM observations WHERE recipient = '{}'",
            common::vault_text()
        ))
        .await;
    assert_eq!(bindable, 0);
    assert_eq!(
        events,
        [
            "SelfTransfer",
            "UnpairedReference",
            "ZeroTransfer",
            "UnpairedReference",
            "UnpairedReference",
            "Outflow",
            "UnpairedReference",
            "Outflow",
            "UnpairedReference",
        ]
    );
}

/// Amendment 0028 (`NFR-6`, `REQ-IC-2`): one step that walks a backlog records the final point it
/// started at, once, and no other head while the chain finalizes on (the latest final head ages as
/// it would without the walk, so `observer_lag_estimate_seconds` and the core's deadlines see the
/// lag). What moves is the watermark, range by range: that is what the reserve check reads as a walk
/// catching up, not a finality stall.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ac_e2_3_nfr_6_a_long_step_moves_the_watermark_and_records_only_its_own_head(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let f = Fixture::new(pool, connect, 40).await;
    f.chain.finalize(12);
    // The chain finalizes on while the step reads: a block at every logs read.
    f.chain.finalize_on_logs(Some(1));
    let step = f.follower().step().await.unwrap();
    assert!(
        matches!(
            step,
            Step::Read {
                first: 1,
                last: 12,
                ..
            }
        ),
        "{step:?}"
    );
    let heads: Vec<i64> = sqlx::query_scalar(
        "SELECT block_number FROM final_heads WHERE network = $1 ORDER BY block_number",
    )
    .bind(NETWORK)
    .fetch_all(&f.admin)
    .await
    .unwrap();
    assert_eq!(heads, [12], "only the step's own final point");
    // The walk moved, range by range, to the point it started at.
    let ranges: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM observation_ranges WHERE network = $1 AND outcome = 'read'",
    )
    .bind(NETWORK)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert!(ranges >= 3, "{ranges} ranges");
    let watermark: Option<i64> =
        sqlx::query_scalar("SELECT watermark FROM observation_watermarks WHERE network = $1")
            .bind(NETWORK)
            .fetch_one(&f.admin)
            .await
            .unwrap();
    assert_eq!(watermark, Some(12));
}

/// F-018, T-018-11 (`REQ-AS-11`): native USDC's real `Upgraded`. Circle's `FiatTokenProxy` emits
/// `Upgraded(address implementation)` with the address **not** indexed: one topic and the address as
/// a 32-byte data word. It is recorded exactly as the indexed form is, `token_upgrade` with the token
/// and the new implementation, never an undecoded shape.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_as_11_native_usdcs_non_indexed_upgraded_is_recorded(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let f = Fixture::new(pool, connect, 3).await;
    let h = f.chain.mine();
    let implementation = Address::repeat_byte(0x2f);
    f.chain.log(
        h.number,
        4,
        tx(h.number as u8),
        u64::from(h.number as u8),
        usdc(),
        vec![evm::UPGRADED_TOPIC],
        implementation.into_word().to_vec(),
    );
    f.advance(2);
    caught_up(&f).await;
    let rows: Vec<(String, String, Option<String>, serde_json::Value)> = sqlx::query_as(
        "SELECT kind::text, detail ->> 'event', amount::text, detail \
             FROM observations WHERE network = 'polygon' ORDER BY position_index",
    )
    .fetch_all(&f.admin)
    .await
    .unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    let (kind, event, amount, detail) = &rows[0];
    assert_eq!(
        (kind.as_str(), event.as_str()),
        ("token_upgrade", "TokenUpgraded")
    );
    assert_eq!(amount, &None);
    assert_eq!(detail["token"], usdc().to_string());
    assert_eq!(detail["implementation"], implementation.to_checksum(None));
    assert!(detail.get("reason").is_none(), "{detail}");
}

/// F-018, T-018-11 (`REQ-AS-11`, `REQ-IC-2`): an admitted origin token's `Upgraded(address)` (EIP-1967:
/// its implementation changed) is recorded once, at its log, as its own kind, `token_upgrade`, with
/// the token and the new implementation, and is no movement: no amount, sender or recipient, so
/// nothing binds it. The same event from an address that is no admitted token is not read at all.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_as_11_an_admitted_tokens_upgrade_is_recorded_as_its_own_kind(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let f = Fixture::new(pool, connect, 3).await;
    let h = f.chain.mine();
    let implementation = Address::repeat_byte(0x1e);
    f.chain.log(
        h.number,
        7,
        tx(h.number as u8),
        u64::from(h.number as u8),
        usdc(),
        vec![evm::UPGRADED_TOPIC, implementation.into_word()],
        vec![],
    );
    f.chain.log(
        h.number,
        8,
        tx(h.number as u8 + 1),
        u64::from(h.number as u8) + 1,
        Address::repeat_byte(0x77),
        vec![evm::UPGRADED_TOPIC, implementation.into_word()],
        vec![],
    );
    f.advance(2);
    caught_up(&f).await;
    #[allow(clippy::type_complexity)]
    let rows: Vec<(
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        serde_json::Value,
    )> = sqlx::query_as(
        "SELECT kind::text, detail ->> 'event', amount::text, sender, recipient, detail \
             FROM observations WHERE network = 'polygon' ORDER BY position_index",
    )
    .fetch_all(&f.admin)
    .await
    .unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    let (kind, event, amount, sender, recipient, detail) = &rows[0];
    assert_eq!(
        (kind.as_str(), event.as_str()),
        ("token_upgrade", "TokenUpgraded")
    );
    assert_eq!((amount, sender, recipient), (&None, &None, &None));
    assert_eq!(detail["token"], usdc().to_string());
    assert_eq!(detail["implementation"], implementation.to_checksum(None));
    assert_eq!(
        f.count("SELECT position_index FROM observations WHERE network = 'polygon'")
            .await,
        7
    );
}

/// Amendment 0032, A5: a step reads at most `max_ranges_per_step` ranges and returns `Read` with
/// the range it covered, so a long backlog is walked in steps (and the loop beats between them).
/// Each range is recorded in its own transaction: the watermark is already at the step's last
/// block when it returns, and the walk ends with `CaughtUp` at the head as before.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn amendment_0032_a_step_reads_at_most_the_bounded_ranges_and_the_watermark_advances(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let f = Fixture::new(pool, connect, 20).await;
    f.chain.finalize(19);
    // The fixture's ranges are 4 blocks wide; the final point is block 19, the start block 1.
    let mut follower = f.follower();
    follower.max_ranges_per_step = 2;
    let watermark = || bezent_evm_endpoint::store::watermark(&f.endpoint, NETWORK);
    assert_eq!(watermark().await.unwrap(), None);
    let Step::Read { first, last, .. } = follower.step().await.unwrap() else {
        panic!("a step with a backlog reads");
    };
    assert_eq!((first, last), (1, 8));
    assert_eq!(watermark().await.unwrap(), Some(8));
    let Step::Read { first, last, .. } = follower.step().await.unwrap() else {
        panic!("a step with a backlog reads");
    };
    assert_eq!((first, last), (9, 16));
    assert_eq!(watermark().await.unwrap(), Some(16));
    // The last step has less than its bound left: it ends at the head.
    let Step::Read { first, last, .. } = follower.step().await.unwrap() else {
        panic!("a step with a backlog reads");
    };
    assert_eq!((first, last), (17, 19));
    assert_eq!(watermark().await.unwrap(), Some(19));
    assert_eq!(
        follower.step().await.unwrap(),
        Step::CaughtUp { watermark: 19 }
    );
}

async fn other_gaps(f: &Fixture) -> Vec<(i64, i64)> {
    sqlx::query_as(
        "SELECT DISTINCT first_block, last_block FROM other_token_gaps \
         WHERE network = 'polygon' AND NOT filled ORDER BY 1",
    )
    .fetch_all(&f.admin)
    .await
    .unwrap()
}

/// GHSA-36gm-47hq-pfx7 (`REQ-OB-3`, F-009 NOTES N3): a range a provider will not answer whole (its
/// result cap) is read again in halves, down to one block, before anything is a gap; the sizes
/// grow back after. Only a block that cannot be read alone is a gap, filled when it can be.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ghsa_36gm_req_ob_3_a_range_that_fails_is_split_until_it_reads(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let f = Fixture::new(pool, connect, 3).await;
    // Blocks 3 and 4 hold two arrivals each: four answers to one query for blocks 1 to 4.
    for _ in 0..2 {
        let h = f.chain.mine();
        for i in 0..2 {
            transfer_log(
                &f.chain,
                h.number,
                i,
                tx(h.number as u8 * 10 + i as u8),
                usdc(),
                depositor(),
                vault(),
                U256::from(100 + i),
            );
        }
    }
    f.chain.finalize(4);
    f.chain.max_logs(Some(2));
    assert_eq!(caught_up(&f).await, Step::CaughtUp { watermark: 4 });
    let events: Vec<_> = observations(&f)
        .await
        .into_iter()
        .map(|r| r.1.unwrap())
        .collect();
    assert_eq!(events, ["Arrival"; 4]);
    assert_eq!(
        f.count("SELECT count(*) FROM observation_ranges WHERE outcome = 'gap'")
            .await,
        0,
        "nothing was a gap: each half read"
    );
    // The fixture's 4-block range was split: blocks 1-2, then 3, then 4.
    let ranges: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT first_block, last_block FROM observation_ranges \
         WHERE outcome = 'read' ORDER BY first_block",
    )
    .fetch_all(&f.admin)
    .await
    .unwrap();
    assert_eq!(ranges, [(1, 2), (3, 3), (4, 4)]);

    // A block with three, one more than the cap: only it is a gap, after the blocks before it.
    f.chain.mine();
    let h = f.chain.mine();
    for i in 0..3 {
        transfer_log(
            &f.chain,
            h.number,
            i,
            tx(60 + i as u8),
            usdc(),
            depositor(),
            vault(),
            U256::from(7),
        );
    }
    f.chain.finalize(h.number);
    let Step::Gap { first, last, .. } = caught_up(&f).await else {
        panic!("not a gap");
    };
    assert_eq!((first, last), (h.number, h.number));
    assert_eq!(
        f.count("SELECT coalesce(max(watermark), 0) FROM observation_watermarks")
            .await,
        i64::try_from(h.number - 1).unwrap()
    );
    // The provider lifts its cap: the gap is filled from history.
    f.chain.max_logs(None);
    assert_eq!(
        caught_up(&f).await,
        Step::CaughtUp {
            watermark: h.number
        }
    );
    assert_eq!(
        f.count("SELECT count(*) FROM observation_gaps WHERE NOT filled")
            .await,
        0
    );
    assert_eq!(observations(&f).await.len(), 7);
}

/// GHSA-36gm-47hq-pfx7: a contract nobody admitted floods the vault with `Transfer` logs, more in
/// one block than a provider answers. The watermark's queries never ask for them: admitted
/// arrivals before, beside and after them are recorded, and the watermark reaches the final point.
/// The other tokens' stream cannot read that block, records it as a gap of its own, and moves on
/// to record a real other-token arrival after it.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ghsa_36gm_req_in_6_a_junk_transfer_flood_never_reaches_admitted_observation(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let f = Fixture::new(pool, connect, 3).await;
    let junk = Address::repeat_byte(0x5a);
    let other = Address::repeat_byte(0x6b);
    let flooded = f.chain.mine().number;
    // An admitted arrival, then fifty junk transfers of one unit to the vault, in one block.
    transfer_log(
        &f.chain,
        flooded,
        0,
        tx(1),
        usdc(),
        depositor(),
        vault(),
        U256::from(700),
    );
    for i in 0..50 {
        transfer_log(
            &f.chain,
            flooded,
            1 + i,
            tx(2),
            junk,
            Address::repeat_byte(0x01),
            vault(),
            U256::from(1),
        );
    }
    // Later: another admitted arrival, and a real arrival of a token nobody admitted.
    let later = f.chain.mine().number;
    transfer_log(
        &f.chain,
        later,
        0,
        tx(3),
        usdc(),
        depositor(),
        vault(),
        U256::from(800),
    );
    transfer_log(
        &f.chain,
        later,
        1,
        tx(4),
        other,
        depositor(),
        vault(),
        U256::from(5),
    );
    f.chain.finalize(later);
    f.chain.max_logs(Some(10));
    assert_eq!(caught_up(&f).await, Step::CaughtUp { watermark: later });
    let rows = observations(&f).await;
    let seen: Vec<_> = rows
        .iter()
        .map(|r| (r.0, r.1.clone().unwrap(), r.2.clone().unwrap()))
        .collect();
    let n = |b: u64| i64::try_from(b).unwrap();
    assert_eq!(
        seen,
        [
            (n(flooded), "Arrival".into(), usdc().to_string()),
            (n(later), "Arrival".into(), usdc().to_string()),
            (n(later), "OtherArrival".into(), other.to_string()),
        ]
    );
    // The watermark's own record has no gap; the other tokens' stream has one, at that block.
    assert_eq!(
        f.count("SELECT count(*) FROM observation_ranges WHERE outcome = 'gap'")
            .await,
        0
    );
    assert_eq!(other_gaps(&f).await, [(n(flooded), n(flooded))]);
    // A payout's proof waits only for the watermark, which is at the final point.
    assert_eq!(
        bezent_evm_endpoint::store::watermark(&f.endpoint, NETWORK)
            .await
            .unwrap(),
        Some(later)
    );
    // Looking again changes nothing, and does not retry the gap within the hour.
    assert_eq!(caught_up(&f).await, Step::CaughtUp { watermark: later });
    assert_eq!(observations(&f).await.len(), 3);
    assert_eq!(
        f.count("SELECT count(*) FROM other_token_ranges WHERE outcome = 'gap'")
            .await,
        1
    );
}

/// GHSA-36gm-47hq-pfx7 (`REQ-IN-6`): an open gap of the other tokens' stream whose last try is an
/// hour old is read again, and what it holds is recorded then.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ghsa_36gm_req_in_6_an_other_tokens_gap_is_tried_again_and_filled(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let f = Fixture::new(pool, connect, 3).await;
    let other = Address::repeat_byte(0x6b);
    transfer_log(
        &f.chain,
        2,
        0,
        tx(1),
        other,
        depositor(),
        vault(),
        U256::from(9),
    );
    // Block 2 was a gap of the stream two hours ago (written by the migration owner here).
    let head = f.chain.header_at(2);
    sqlx::query(
        "INSERT INTO other_token_ranges (network, first_block, last_block, outcome, \
           final_block_number, final_block_hash, reason, recorded_at) \
         VALUES ('polygon', 2, 2, 'gap', 2, $1, 'query returned more than 10000 results', \
           now() - interval '2 hours')",
    )
    .bind(head.hash.as_slice())
    .execute(&f.admin)
    .await
    .unwrap();
    assert_eq!(caught_up(&f).await, Step::CaughtUp { watermark: 2 });
    let rows = observations(&f).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].1.as_deref(), Some("OtherArrival"));
    assert!(other_gaps(&f).await.is_empty());
}

/// GHSA-36gm-47hq-pfx7, F-009 NOTES N4: a `Transfer` of nothing is never an arrival. An admitted
/// token's zero transfer to the vault is a `ZeroTransfer` with no recipient (nothing can bind
/// it); another token's is not recorded at all; and a zero payment from the vault to a declared
/// pool does not make the pool's transfer to the vault a `Conversion`, which would skip a
/// deposit's sender exclusions.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ghsa_36gm_n4_zero_value_transfers_are_not_arrivals_or_conversions(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let f = Fixture::new(pool, connect, 3).await;
    let h = f.chain.mine();
    let n = h.number;
    transfer_log(
        &f.chain,
        n,
        0,
        tx(1),
        usdc(),
        depositor(),
        vault(),
        U256::ZERO,
    );
    transfer_log(
        &f.chain,
        n,
        1,
        tx(2),
        Address::repeat_byte(0x5a),
        depositor(),
        vault(),
        U256::ZERO,
    );
    // Anyone's `transferFrom(vault, pool, 0)`, beside the pool's payment to the vault.
    transfer_log(
        &f.chain,
        n,
        2,
        tx(3),
        usdt0(),
        vault(),
        pool_address(),
        U256::ZERO,
    );
    transfer_log(
        &f.chain,
        n,
        3,
        tx(3),
        usdc(),
        pool_address(),
        vault(),
        U256::from(500),
    );
    f.chain.finalize(n);
    caught_up(&f).await;
    let rows = observations(&f).await;
    let events: Vec<_> = rows.iter().map(|r| r.1.clone().unwrap()).collect();
    assert_eq!(events, ["ZeroTransfer", "ZeroTransfer", "Arrival"]);
    assert_eq!(rows[0].5, None, "a zero transfer has no recipient column");
    assert_eq!(rows[0].7["to"], common::vault_text());
    // The pool's payment is an arrival from the pool, so a deposit's exclusions see its sender.
    assert_eq!(
        rows[2].4.as_deref(),
        Some(pool_address().to_string().as_str())
    );
    assert!(rows[2].7.get("conversion").is_none());
    assert_eq!(
        f.count(
            "SELECT count(*) FROM observations \
             WHERE kind IN ('arrival', 'conversion_output') AND amount = 0"
        )
        .await,
        0
    );
}

/// GHSA-36gm-47hq-pfx7: anyone can call the emitter, so a flood of bare `Reference`s never holds
/// the watermark; a payout's reference is still paired, from its transaction's receipt, and a
/// bare emit is still recorded, by the other tokens' stream, never as a payout.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ghsa_36gm_inv_14_a_reference_flood_never_holds_the_watermark_and_payouts_still_pair(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let f = Fixture::new(pool, connect, 3).await;
    let emitter = contracts().emitter;
    let h = f.chain.mine();
    let d = delivery(B256::repeat_byte(0x77), 250);
    payout_logs(&f.chain, h.number, tx(9), &d);
    let flooded = f.chain.mine().number;
    for i in 0..30 {
        f.chain.log(
            flooded,
            i,
            tx(3),
            3,
            emitter,
            vec![evm::REFERENCE_TOPIC, B256::repeat_byte(0x77)],
            vec![],
        );
    }
    let bare = f.chain.mine().number;
    f.chain.log(
        bare,
        0,
        tx(4),
        4,
        emitter,
        vec![evm::REFERENCE_TOPIC, B256::repeat_byte(0x44)],
        vec![],
    );
    f.chain.finalize(bare);
    f.chain.max_logs(Some(10));
    assert_eq!(caught_up(&f).await, Step::CaughtUp { watermark: bare });
    let rows = observations(&f).await;
    let events: Vec<_> = rows.iter().map(|r| (r.0, r.1.clone().unwrap())).collect();
    let n = |b: u64| i64::try_from(b).unwrap();
    assert_eq!(
        events,
        [
            (n(h.number), "Payout".into()),
            (n(bare), "UnpairedReference".into())
        ]
    );
    assert_eq!(rows[0].6.as_deref(), Some(d.reference.as_slice()));
    assert_eq!(other_gaps(&f).await, [(n(flooded), n(flooded))]);
}

/// GHSA-36gm-47hq-pfx7 (review finding 5): a range is read again in halves only when a provider
/// refuses it for its size (`-32005`, a result cap) or the two answer it differently. A timeout or
/// a connection error is a gap of the whole range at once, never nine more requests.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ghsa_36gm_review_5_only_a_cap_shaped_error_halves_a_timeout_is_a_gap_at_once(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use bezent_evm_endpoint::observe::cap_shaped;
    for (text, cap) in [
        (
            "a: eth_getLogs: error -32005: query returned more than 10000 results",
            true,
        ),
        (
            "b: eth_getLogs: error -32602: Log response size exceeded",
            true,
        ),
        ("b: eth_getLogs: response size limit exceeded", true),
        ("a: eth_getLogs: block range too large", true),
        ("a: eth_getLogs: too many results", true),
        ("a: eth_getLogs: HTTP 413", true),
        ("a: eth_getLogs: the request timed out", false),
        ("a: eth_getLogs: transport error", false),
        ("a: eth_getLogs: HTTP 503", false),
    ] {
        assert_eq!(cap_shaped(text), cap, "{text}");
    }

    let f = Fixture::new(pool, connect, 3).await;
    f.chain.mine();
    f.chain.mine();
    f.chain.finalize(4);
    // A timeout: blocks 1 to 4, one range of the fixture's size, are a gap at once.
    f.chain
        .fail_logs(Some("a: eth_getLogs: the request timed out"));
    let Step::Gap { first, last, .. } = f.follower().step().await.unwrap() else {
        panic!("not a gap");
    };
    assert_eq!((first, last), (1, 4));
    // A cap-shaped refusal: halved down to one block before it is a gap.
    f.chain
        .fail_logs(Some("a: eth_getLogs: error -32005: limit exceeded"));
    let Step::Gap { first, last, .. } = f.follower().step().await.unwrap() else {
        panic!("not a gap");
    };
    assert_eq!((first, last), (1, 1));
    f.chain.fail_logs(None);
    assert_eq!(caught_up(&f).await, Step::CaughtUp { watermark: 4 });
}

/// GHSA-36gm-47hq-pfx7 (review finding 6): the receipt of a payout is compared between the
/// providers only on the logs read from it (the emitter's references, the vault's transfers out).
/// A provider that shows another log in the transaction (a network's fee log) holds nothing; one
/// that differs on the reference is a disagreement.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ghsa_36gm_review_6_a_receipt_is_compared_on_the_logs_read_from_it(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let a = MockChain::new(CHAIN_ID, 3);
    for _ in 0..2 {
        a.mine();
    }
    a.finalize(4);
    let b = a.fork();
    let f = Fixture::with_chains(pool, connect, a, b).await;
    let fee_log = Address::repeat_byte(0x10);
    for c in f.chains() {
        payout_logs(&c, 3, tx(0x33), &delivery(B256::repeat_byte(0x91), 700));
        payout_logs(&c, 4, tx(0x44), &delivery(B256::repeat_byte(0x92), 800));
    }
    // Provider b alone shows a fee log in block 3's payout transaction.
    f.chain_b.log(
        3,
        2,
        tx(0x33),
        0,
        fee_log,
        vec![B256::repeat_byte(0xfe)],
        vec![1],
    );
    // And block 4's reference differently.
    f.chain_b.drop_logs(4);
    payout_logs(
        &f.chain_b,
        4,
        tx(0x44),
        &delivery(B256::repeat_byte(0x93), 800),
    );
    let Step::Gap {
        first,
        last,
        reason,
    } = caught_up(&f).await
    else {
        panic!("block 4's references differ: not a gap");
    };
    assert_eq!((first, last), (4, 4), "{reason}");
    assert!(reason.contains("the logs of"), "{reason}");
    let rows = observations(&f).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].1.as_deref(), Some("Payout"));
    assert_eq!(
        rows[0].6.as_deref(),
        Some(B256::repeat_byte(0x91).as_slice())
    );
}

/// GHSA-36gm-47hq-pfx7 (review finding 4): a gap of the other tokens' stream is tried at most its
/// declared number of times, an hour apart, one gap a pass; the try that spends them gives it up,
/// records a read anomaly that `ops_observables()` counts, and it is never tried again.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ghsa_36gm_review_4_a_gap_is_given_up_after_its_tries_and_counted(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let f = Fixture::new(pool, connect, 3).await;
    let junk = Address::repeat_byte(0x5a);
    for i in 0..5 {
        transfer_log(
            &f.chain,
            2,
            i,
            tx(2),
            junk,
            depositor(),
            vault(),
            U256::from(1),
        );
    }
    f.chain.max_logs(Some(3));
    // Two earlier tries at block 2, two hours ago (written by the migration owner here).
    let head = f.chain.header_at(2);
    for _ in 0..2 {
        sqlx::query(
            "INSERT INTO other_token_ranges (network, first_block, last_block, outcome, \
               final_block_number, final_block_hash, reason, recorded_at) \
             VALUES ('polygon', 2, 2, 'gap', 2, $1, 'query returned more than 3 results', \
               now() - interval '2 hours')",
        )
        .bind(head.hash.as_slice())
        .execute(&f.admin)
        .await
        .unwrap();
    }
    while let Step::Read { .. } = f.follower().step().await.unwrap() {}
    let metric = |name: &'static str| {
        let admin = f.admin.clone();
        async move {
            sqlx::query_scalar::<_, Option<String>>(
                "SELECT value::text FROM ops_observables() WHERE metric = $1 AND network = 'polygon'",
            )
            .bind(name)
            .fetch_one(&admin)
            .await
            .unwrap()
        }
    };
    assert_eq!(metric("other_token_open_gaps").await.as_deref(), Some("1"));
    // The third try fails too: three tries, the bound; given up.
    f.follower()
        .step_other(Duration::from_secs(20), 3)
        .await
        .unwrap();
    let gap: (i64, bool, bool) = sqlx::query_as(
        "SELECT tries, filled, abandoned FROM other_token_gaps WHERE network = 'polygon' \
         AND first_block = 2",
    )
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(gap, (3, false, true));
    let anomalies: Vec<(String, serde_json::Value)> =
        sqlx::query_as("SELECT kind, detail FROM evm_read_anomalies ORDER BY id")
            .fetch_all(&f.admin)
            .await
            .unwrap();
    assert_eq!(anomalies.len(), 1, "{anomalies:?}");
    assert_eq!(anomalies[0].0, "other-token-gap-abandoned");
    assert_eq!(anomalies[0].1["tries"], 3);
    assert_eq!(
        metric("evm_read_anomalies_last_hour").await.as_deref(),
        Some("1")
    );
    assert_eq!(metric("other_token_open_gaps").await.as_deref(), Some("0"));
    // Never tried again, even when its last try is old and the provider would answer now.
    f.chain.max_logs(None);
    let retry = bezent_evm_endpoint::store::other_gap_to_retry(&f.endpoint, NETWORK)
        .await
        .unwrap();
    assert_eq!(retry, None);
    assert!(observations(&f).await.is_empty());
}

/// GHSA-36gm-47hq-pfx7 (review finding 3): one pass prepares the payouts and runs the prover
/// before the other tokens' stream, and gives that stream no more than its budget: a provider that
/// never answers its broad query neither delays the payout nor holds the pass.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ghsa_36gm_review_3_the_other_stream_runs_after_payouts_and_proofs_within_its_budget(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use bezent_evm_endpoint::pass::{self, OtherBounds};
    let f = Fixture::new(pool, connect, 3).await;
    let other_token = Address::repeat_byte(0x6b);
    transfer_log(
        &f.chain,
        2,
        0,
        tx(1),
        other_token,
        depositor(),
        vault(),
        U256::from(9),
    );
    let order = f
        .order_payout(B256::repeat_byte(0x21), common::beneficiary(), 700)
        .await;
    let bounds = OtherBounds {
        budget: Duration::from_millis(300),
        max_tries: 24,
    };
    // The broad query hangs: the pass still prepares the payout, and ends after the budget.
    f.chain.hang_unaddressed_logs(true);
    let (follower, submitter, prover) = (f.follower(), f.submitter(), f.prover());
    let started = Instant::now();
    let ran = tokio::time::timeout(
        Duration::from_secs(20),
        pass::run(&follower, &submitter, &prover, bounds, || {}),
    )
    .await
    .expect("the pass ended within its budget")
    .unwrap();
    assert!(ran.caught_up && !ran.provider_failed, "{ran:?}");
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(
        f.count(&format!(
            "SELECT count(*) FROM prepared_transactions p JOIN intents i \
             ON i.id = p.order_intent_id WHERE i.id = {order}"
        ))
        .await,
        1,
        "the payout was prepared"
    );
    assert_eq!(
        f.count("SELECT count(*) FROM other_token_ranges").await,
        0,
        "the stream used its budget and recorded nothing"
    );
    // It answers again: the next pass records the other arrival, after the payout's preparation.
    f.chain.hang_unaddressed_logs(false);
    let order2 = f
        .order_payout(B256::repeat_byte(0x22), common::beneficiary(), 800)
        .await;
    pass::run(&follower, &submitter, &prover, bounds, || {})
        .await
        .unwrap();
    let after: bool = sqlx::query_scalar(
        "SELECT (SELECT min(recorded_at) FROM other_token_ranges) > \
                (SELECT p.recorded_at FROM prepared_transactions p WHERE p.order_intent_id = $1)",
    )
    .bind(order2)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert!(after, "the other tokens' stream ran after the payout");
    let rows = observations(&f).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].1.as_deref(), Some("OtherArrival"));
}
