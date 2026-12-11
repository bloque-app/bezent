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
/// it after the payouts and the proofs, GHSA-36gm-47hq-pfx7). A step that narrowed a range goes on,
/// as the loop's does.
async fn caught_up(f: &Fixture) -> Step {
    loop {
        let step = f.follower().step().await.unwrap();
        other(f).await;
        match step {
            Step::Read { .. } | Step::Narrowed { .. } => continue,
            other => return other,
        }
    }
}

/// One pass of the other tokens' stream, with the default budget and tries.
async fn other(f: &Fixture) {
    f.follower()
        .step_other(common::other_bounds(24))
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
    // A log at another hash is read again in halves, so only its block is the gap and the blocks
    // before it are read (GHSA-36gm-47hq-pfx7, final review H1).
    assert_eq!((first, last), (block, block));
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
    // A timeout may be the range's size: it is read again in halves down to one block, which is
    // the gap (GHSA-36gm-47hq-pfx7, final review H1).
    assert_eq!((first, last), (1, 1));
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

/// GHSA-36gm-47hq-pfx7 (final review H1, C): only a failed connection or a rate limit, as the
/// transport saw it, is never halved; every other failure is, since a provider that cannot answer a
/// heavy range may say so in any words. The kind is never read from the words: a provider's message
/// that says "HTTP 429" or "the connection failed" is halved like any other.
#[test]
fn ghsa_36gm_final_c_only_a_failed_connection_or_a_rate_limit_by_kind_is_never_halved() {
    use bezent_evm_endpoint::observe::Failure;
    use bezent_evm_endpoint::pair::Read;
    use bezent_evm_endpoint::rpc::Fault;
    for (text, fault, refused) in [
        (
            "a: eth_getLogs: transport error: the connection failed",
            Fault::Connect,
            true,
        ),
        ("a: eth_getLogs: HTTP 429", Fault::RateLimited, true),
        // The same words, from a provider's own message: no kind.
        (
            "a: eth_getLogs: transport error: the connection failed",
            Fault::Other,
            false,
        ),
        ("a: eth_getLogs: HTTP 429", Fault::Other, false),
        (
            "a: eth_getLogs: error -32005: HTTP 429 too many requests",
            Fault::Other,
            false,
        ),
        (
            "a: eth_getLogs: error -32000: upstream: the connection failed",
            Fault::Other,
            false,
        ),
        ("a: eth_getLogs: the request timed out", Fault::Other, false),
        ("a: eth_getLogs: HTTP 502", Fault::Other, false),
        ("a: eth_getLogs: HTTP 503", Fault::Other, false),
        ("a: eth_getLogs: transport error", Fault::Other, false),
        (
            "a: eth_getLogs: error -32005: query returned more than 10000 results",
            Fault::Other,
            false,
        ),
    ] {
        let f = Failure::of(Read::Unavailable(text.into(), fault));
        assert_eq!(
            (f.refused, f.split),
            (refused, !refused),
            "{text} {fault:?}"
        );
        assert!(f.reason.contains(text), "{f:?}");
    }
    let f = Failure::of(Read::Disagree("HTTP 429".into()));
    assert_eq!((f.refused, f.split), (false, true));
}

/// GHSA-36gm-47hq-pfx7 (final review H1): anyone can send the vault zero-value transfers of the
/// admitted token, which the watermark's own query has to read. A provider that cannot answer a
/// range of more than 7 such blocks, whether it says so with a timeout, a 5xx or a cap in words no
/// list knows, never holds the watermark: the walk halves (one step each, which beats the health
/// check), reads, and reaches the final point with nothing a gap; a range costs at most
/// `halvings(100)` = 7 failed reads before it reads. Only a failed connection or a rate limit is a
/// gap of the whole range at once.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ghsa_36gm_final_h1_a_range_too_heavy_for_a_provider_never_holds_the_watermark(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use bezent_evm_endpoint::observe::{Follower, Memory};
    let f = Fixture::new(pool, connect, 3).await;
    let memory = Memory::default();
    let follower = || Follower {
        max_range: 100,
        max_ranges_per_step: 20,
        memory: &memory,
        ..f.follower()
    };
    let attacker = Address::repeat_byte(0x5a);
    let mut arrivals = 0;
    for (n, reason) in [
        "a: eth_getLogs: the request timed out",
        "a: eth_getLogs: HTTP 502",
        "a: eth_getLogs: error -32000: query exceeds max results 20000",
    ]
    .into_iter()
    .enumerate()
    {
        // 150 blocks, each with a zero-value transfer of the admitted token into the vault; an
        // honest arrival in the last.
        let mut last = 0;
        for i in 0..150u64 {
            last = f.chain.mine().number;
            transfer_log(
                &f.chain,
                last,
                0,
                B256::left_padding_from(&(1_000 * (n as u64 + 1) + i).to_be_bytes()),
                usdc(),
                attacker,
                vault(),
                U256::ZERO,
            );
        }
        transfer_log(
            &f.chain,
            last,
            1,
            tx(0xa0 + n as u8),
            usdc(),
            depositor(),
            vault(),
            U256::from(700),
        );
        arrivals += 1;
        f.chain.finalize(last);
        f.chain.fail_wide_logs(Some((7, reason)));
        // A new process for each kind of failure, at `max_range`: a walk that remembers a narrowed
        // size reads under it until `GROW_AFTER` reads in a row widen it (final review B).
        let memory = Memory::default();
        let follower = || Follower {
            max_range: 100,
            max_ranges_per_step: 20,
            memory: &memory,
            ..f.follower()
        };
        // The most steps in a row that narrowed with nothing read: a range's halvings.
        let watermark = || bezent_evm_endpoint::store::watermark(&f.endpoint, NETWORK);
        let (mut narrowed_in_a_row, mut most_in_a_row) = (0, 0);
        loop {
            let before = watermark().await.unwrap();
            match follower().step().await.unwrap() {
                Step::Narrowed {
                    size, reason: why, ..
                } => {
                    assert!(why.contains(reason), "{why}");
                    assert!(size >= 1);
                    if watermark().await.unwrap() == before {
                        narrowed_in_a_row += 1;
                        most_in_a_row = most_in_a_row.max(narrowed_in_a_row);
                    } else {
                        narrowed_in_a_row = 1;
                    }
                }
                Step::Read { .. } => narrowed_in_a_row = 0,
                Step::CaughtUp { watermark } => {
                    assert_eq!(watermark, last, "{reason}");
                    break;
                }
                other => panic!("{reason}: {other:?}"),
            }
        }
        assert!(
            (1..=7).contains(&most_in_a_row),
            "{reason}: {most_in_a_row} halvings in a row"
        );
        assert_eq!(
            f.count("SELECT count(*) FROM observation_ranges WHERE outcome = 'gap'")
                .await,
            0,
            "{reason}"
        );
        let rows = observations(&f).await;
        assert_eq!(
            rows.iter()
                .filter(|r| r.1.as_deref() == Some("Arrival"))
                .count(),
            arrivals,
            "{reason}"
        );
        assert_eq!(
            rows.iter()
                .filter(|r| r.1.as_deref() == Some("ZeroTransfer"))
                .count(),
            150 * arrivals,
            "{reason}"
        );
    }

    // A failed connection, or a rate limit, as the transport saw it, says nothing of the range: a
    // gap of it at once, not halved (a new process, at `max_range`).
    for (reason, fault) in [
        (
            "a: eth_getLogs: transport error: the connection failed",
            bezent_evm_endpoint::rpc::Fault::Connect,
        ),
        (
            "a: eth_getLogs: HTTP 429",
            bezent_evm_endpoint::rpc::Fault::RateLimited,
        ),
    ] {
        let block = f.chain.mine().number;
        for _ in 0..19 {
            f.chain.mine();
        }
        f.chain.finalize(block + 19);
        f.chain.fail_wide_logs_as(Some((7, reason, fault)));
        let fresh = Memory::default();
        let step = Follower {
            max_range: 100,
            memory: &fresh,
            ..f.follower()
        }
        .step()
        .await
        .unwrap();
        let Step::Gap { first, last, .. } = step else {
            panic!("{reason}: {step:?}");
        };
        assert_eq!((first, last), (block, block + 19), "{reason}");
        f.chain.fail_wide_logs(None);
        while let Step::Read { .. } | Step::Narrowed { .. } = follower().step().await.unwrap() {}
        assert_eq!(
            bezent_evm_endpoint::store::watermark(&f.endpoint, NETWORK)
                .await
                .unwrap(),
            Some(block + 19)
        );
    }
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
    while let Step::Read { .. } | Step::Narrowed { .. } = f.follower().step().await.unwrap() {}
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
        .step_other(common::other_bounds(3))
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
    let retry = bezent_evm_endpoint::store::other_gap_to_retry(&f.endpoint, NETWORK, None, 256)
        .await
        .unwrap();
    assert_eq!(retry, bezent_evm_endpoint::store::GapSearch::NoneAfter);
    assert!(observations(&f).await.is_empty());
}

/// GHSA-36gm-47hq-pfx7 (review finding 3, final review M1): one pass prepares the payouts and runs
/// the prover before the other tokens' stream. The stream's budget only stops it starting a read: a
/// read that hangs runs to its own limit and is then recorded as a failed try of its range, never
/// dropped, so a stream that cannot read shows in `other_token_open_gaps` and moves on; one that
/// does not run at all shows in `other_token_lag_blocks`. A gap whose retry hangs is a try too,
/// and is not due again within the hour.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ghsa_36gm_final_m1_the_other_streams_budget_never_cuts_a_read_unrecorded(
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
    // Before any range is read there is no watermark, and no lag to tell.
    assert_eq!(metric("other_token_lag_blocks").await, None);
    let order = f
        .order_payout(B256::repeat_byte(0x21), common::beneficiary(), 700)
        .await;
    let bounds = OtherBounds {
        budget: Duration::from_millis(100),
        read_limit: Duration::from_millis(600),
        max_tries: 24,
    };
    // The broad query hangs: the pass still prepares the payout, and the stream's read is cut at
    // its limit, after the budget, and recorded.
    f.chain.hang_unaddressed_logs(true);
    let (follower, submitter, prover) = (f.follower(), f.submitter(), f.prover());
    let started = Instant::now();
    let beats = std::sync::atomic::AtomicUsize::new(0);
    let ran = tokio::time::timeout(
        Duration::from_secs(20),
        pass::run(&follower, &submitter, &prover, bounds, || {
            beats.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }),
    )
    .await
    .expect("the pass ended within its budget and one read's limit")
    .unwrap();
    assert!(ran.caught_up && !ran.provider_failed, "{ran:?}");
    let took = started.elapsed();
    assert!(
        took >= Duration::from_millis(550),
        "the read ran past the budget: {took:?}"
    );
    assert!(took < Duration::from_secs(10), "{took:?}");
    assert!(beats.load(std::sync::atomic::Ordering::Relaxed) >= 1);
    assert_eq!(
        f.count(&format!(
            "SELECT count(*) FROM prepared_transactions p JOIN intents i \
             ON i.id = p.order_intent_id WHERE i.id = {order}"
        ))
        .await,
        1,
        "the payout was prepared"
    );
    let tried: Vec<(i64, i64, String, String)> = sqlx::query_as(
        "SELECT first_block, last_block, outcome, reason FROM other_token_ranges ORDER BY id",
    )
    .fetch_all(&f.admin)
    .await
    .unwrap();
    assert_eq!(tried.len(), 1, "{tried:?}");
    assert_eq!((tried[0].0, tried[0].1, tried[0].2.as_str()), (1, 2, "gap"));
    assert!(
        tried[0].3.contains("did not end within 600 ms"),
        "{tried:?}"
    );
    assert_eq!(metric("other_token_open_gaps").await.as_deref(), Some("1"));
    assert_eq!(metric("other_token_lag_blocks").await.as_deref(), Some("0"));

    // It answers again: the stream goes on after its gap, after the payout's preparation; the gap
    // waits for its hour.
    f.chain.hang_unaddressed_logs(false);
    let later = f.chain.mine().number;
    transfer_log(
        &f.chain,
        later,
        0,
        tx(2),
        other_token,
        depositor(),
        vault(),
        U256::from(11),
    );
    f.chain.finalize(later);
    let order2 = f
        .order_payout(B256::repeat_byte(0x22), common::beneficiary(), 800)
        .await;
    pass::run(&follower, &submitter, &prover, bounds, || {})
        .await
        .unwrap();
    let after: bool = sqlx::query_scalar(
        "SELECT (SELECT max(recorded_at) FROM other_token_ranges) > \
                (SELECT p.recorded_at FROM prepared_transactions p WHERE p.order_intent_id = $1)",
    )
    .bind(order2)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert!(after, "the other tokens' stream ran after the payout");
    let rows = observations(&f).await;
    let others: Vec<_> = rows
        .iter()
        .filter(|r| r.1.as_deref() == Some("OtherArrival"))
        .map(|r| r.0)
        .collect();
    assert_eq!(others, [i64::try_from(later).unwrap()], "{rows:?}");

    // A stream that does not run lags: the watermark moves on without it.
    for _ in 0..5 {
        f.chain.mine();
    }
    f.chain.finalize(later + 5);
    while let Step::Read { .. } = f.follower().step().await.unwrap() {}
    assert_eq!(metric("other_token_lag_blocks").await.as_deref(), Some("5"));

    // A gap whose retry hangs is one more try, recorded, and the pass ends.
    let head = f.chain.header_at(2);
    sqlx::query(
        "INSERT INTO other_token_ranges (network, first_block, last_block, outcome, \
           final_block_number, final_block_hash, reason, recorded_at) \
         VALUES ('polygon', 2, 2, 'gap', 2, $1, 'HTTP 503', now() - interval '2 hours')",
    )
    .bind(head.hash.as_slice())
    .execute(&f.admin)
    .await
    .unwrap();
    f.chain.hang_unaddressed_logs(true);
    tokio::time::timeout(Duration::from_secs(20), follower.step_other(bounds))
        .await
        .expect("a hanging retry ends at its limit")
        .unwrap();
    let tries: i64 = sqlx::query_scalar(
        "SELECT tries FROM other_token_gaps WHERE network = 'polygon' AND first_block = 2",
    )
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(tries, 2, "the hanging retry is a try");
    f.chain.hang_unaddressed_logs(false);
    assert_eq!(
        bezent_evm_endpoint::store::other_gap_to_retry(&f.endpoint, NETWORK, None, 256)
            .await
            .unwrap(),
        bezent_evm_endpoint::store::GapSearch::NoneAfter,
        "tried now: not due again within the hour"
    );
}

/// GHSA-36gm-47hq-pfx7 (final review L2): a gap of more than one block that fails again is split
/// in two halves, each a gap of its own, so a block that cannot be read hides only itself; a
/// one-block gap is tried, never split.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ghsa_36gm_final_l2_a_gap_that_fails_again_is_split_in_halves(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let f = Fixture::new(pool, connect, 3).await;
    f.chain.mine();
    f.chain.mine();
    f.chain.finalize(4);
    while let Step::Read { .. } = f.follower().step().await.unwrap() {}
    // Blocks 1 to 4 were a gap of the stream two hours ago; block 3 holds more junk than a
    // provider answers.
    let junk = Address::repeat_byte(0x5a);
    for i in 0..5 {
        transfer_log(
            &f.chain,
            3,
            i,
            tx(3),
            junk,
            depositor(),
            vault(),
            U256::from(1),
        );
    }
    f.chain.max_logs(Some(3));
    let head = f.chain.header_at(4);
    sqlx::query(
        "INSERT INTO other_token_ranges (network, first_block, last_block, outcome, \
           final_block_number, final_block_hash, reason, recorded_at) VALUES \
           ('polygon', 1, 4, 'gap', 4, $1, 'the request timed out', now() - interval '2 hours')",
    )
    .bind(head.hash.as_slice())
    .execute(&f.admin)
    .await
    .unwrap();
    f.follower()
        .step_other(common::other_bounds(24))
        .await
        .unwrap();
    let gaps: Vec<(i64, i64, i64, bool, bool, bool)> = sqlx::query_as(
        "SELECT first_block, last_block, tries, filled, abandoned, split FROM other_token_gaps \
         WHERE network = 'polygon' ORDER BY first_block, last_block",
    )
    .fetch_all(&f.admin)
    .await
    .unwrap();
    assert_eq!(
        gaps,
        [
            (1, 2, 1, false, false, false),
            (1, 4, 1, false, false, true),
            (3, 4, 1, false, false, false),
        ]
    );
    let metric: Option<String> = sqlx::query_scalar(
        "SELECT value::text FROM ops_observables() \
         WHERE metric = 'other_token_open_gaps' AND network = 'polygon'",
    )
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(
        metric.as_deref(),
        Some("2"),
        "the halves are open, the whole is not"
    );
    // Neither half is due before its hour.
    assert_eq!(
        bezent_evm_endpoint::store::other_gap_to_retry(&f.endpoint, NETWORK, None, 256)
            .await
            .unwrap(),
        bezent_evm_endpoint::store::GapSearch::NoneAfter
    );

    // A one-block gap that fails again is a try, not a split.
    let h3 = f.chain.header_at(3);
    sqlx::query(
        "INSERT INTO other_token_ranges (network, first_block, last_block, outcome, \
           final_block_number, final_block_hash, reason, recorded_at) VALUES \
           ('polygon', 3, 3, 'gap', 4, $1, 'query returned more than 3 results', \
            now() - interval '2 hours')",
    )
    .bind(h3.hash.as_slice())
    .execute(&f.admin)
    .await
    .unwrap();
    f.follower()
        .step_other(common::other_bounds(24))
        .await
        .unwrap();
    let one: (i64, bool) = sqlx::query_as(
        "SELECT tries, split FROM other_token_gaps WHERE network = 'polygon' \
         AND first_block = 3 AND last_block = 3",
    )
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(one, (2, false));
}

/// GHSA-36gm-47hq-pfx7 (final review L3): the search for a gap to retry looks at a bounded number
/// of gaps, by index, and goes on after the last one it reached; gaps filled, given up or split are
/// passed by one probe each, and their tries are never counted.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ghsa_36gm_final_l3_the_gap_search_is_bounded_and_goes_on_where_it_stopped(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use bezent_evm_endpoint::store::{GapSearch, OtherGap, other_gap_to_retry};
    let f = Fixture::new(pool, connect, 3).await;
    let head = f.chain.header_at(2);
    // Three gaps given up (24 tries each), one filled, one split, then an open one, due.
    let mut sql = String::new();
    for b in 10..13 {
        for _ in 0..24 {
            sql += &format!(
                "('polygon', {b}, {b}, 'gap', 20, 'HTTP 503', now() - interval '3 days'),"
            );
        }
        sql += &format!(
            "('polygon', {b}, {b}, 'abandoned', 20, 'HTTP 503', now() - interval '2 days'),"
        );
    }
    sql += "('polygon', 13, 13, 'gap', 20, 'HTTP 503', now() - interval '2 days'),\
            ('polygon', 13, 13, 'read', 20, NULL, now() - interval '1 day'),\
            ('polygon', 14, 15, 'gap', 20, 'HTTP 503', now() - interval '2 days'),\
            ('polygon', 14, 15, 'split', 20, 'HTTP 503', now() - interval '2 days'),\
            ('polygon', 16, 16, 'gap', 20, 'HTTP 503', now() - interval '3 hours'),\
            ('polygon', 16, 16, 'gap', 20, 'HTTP 503', now() - interval '2 hours')";
    let rows = sql.replace(", 20, ", ", 20, $1, ");
    sqlx::query(&format!(
        "INSERT INTO other_token_ranges (network, first_block, last_block, outcome, \
           final_block_number, final_block_hash, reason, recorded_at) VALUES {rows}"
    ))
    .bind(head.hash.as_slice())
    .execute(&f.admin)
    .await
    .unwrap();
    // Two gaps a search: none in the first two, nor the next two; then the open one.
    let search = |after, limit| other_gap_to_retry(&f.endpoint, NETWORK, after, limit);
    assert_eq!(
        search(None, 2).await.unwrap(),
        GapSearch::NoneUpTo((11, 11))
    );
    assert_eq!(
        search(Some((11, 11)), 2).await.unwrap(),
        GapSearch::NoneUpTo((13, 13))
    );
    let open = GapSearch::Found(OtherGap {
        first: 16,
        last: 16,
        tries: 2,
    });
    assert_eq!(search(Some((13, 13)), 2).await.unwrap(), open);
    assert_eq!(search(None, 256).await.unwrap(), open);
    assert_eq!(
        search(Some((16, 16)), 256).await.unwrap(),
        GapSearch::NoneAfter
    );
}

/// GHSA-36gm-47hq-pfx7 (final review A): the other tokens' stream runs only in a pass whose walk
/// reached the final point, right after that pass's beat. A pass whose pair failed (here a
/// provider that hangs: the walk's reads time out, and the stream's broad query never answers)
/// reads nothing for the stream, even with the largest budget the configuration allows (50 s) and
/// the service's read limit (65 s): its reads would go through the same failing pair. So passes
/// that fail in a row add none of the stream's time to the time without a beat, which stays within
/// the health allowance; the next pass that reaches the final point reads what the stream owes.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ghsa_36gm_final_a_the_other_stream_never_runs_in_a_pass_whose_pair_failed(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use std::sync::Mutex;

    use bezent_evm_endpoint::observe::OTHER_READ_LIMIT;
    use bezent_evm_endpoint::pass::{self, OtherBounds};
    let f = Fixture::new(pool, connect, 3).await;
    assert_eq!(caught_up(&f).await, Step::CaughtUp { watermark: 2 });
    let other_rows = || f.count("SELECT count(*) FROM other_token_ranges");
    let frontier = || bezent_evm_endpoint::store::other_frontier(&f.endpoint, NETWORK);
    assert_eq!(frontier().await.unwrap(), Some(2));
    // The watermark moves on without the stream, which then owes blocks 3 to 7: a stream that
    // ran would read them.
    f.advance(5);
    while let Step::Read { .. } = f.follower().step().await.unwrap() {}
    let before = other_rows().await;

    // A provider of the pair hangs.
    f.chain.hang_unaddressed_logs(true);
    f.chain
        .fail_wide_logs(Some((0, "a: eth_getLogs: the request timed out")));
    f.advance(3);
    let bounds = OtherBounds {
        budget: Duration::from_millis(50_000),
        read_limit: OTHER_READ_LIMIT,
        max_tries: 24,
    };
    let (follower, submitter, prover) = (f.follower(), f.submitter(), f.prover());
    let beats = Mutex::new(Vec::new());
    let started = Instant::now();
    for n in 0..4 {
        let ran = tokio::time::timeout(
            Duration::from_secs(10),
            pass::run(&follower, &submitter, &prover, bounds, || {
                beats.lock().unwrap().push(Instant::now());
            }),
        )
        .await
        .expect("a failing pass reads nothing for the stream, so it never waits on its read limit")
        .unwrap();
        assert!(!ran.caught_up && ran.provider_failed, "pass {n}: {ran:?}");
    }
    let ended = Instant::now();
    assert_eq!(
        other_rows().await,
        before,
        "no other-token read in a pass whose pair failed"
    );
    assert_eq!(frontier().await.unwrap(), Some(2));
    // The longest time with no beat across the four failing passes: none of it is the stream's
    // (its budget alone is 50 s, one read 65 s; the allowance is three polls and 120 s).
    let mut marks = vec![started];
    marks.extend(beats.lock().unwrap().iter().copied());
    marks.push(ended);
    let longest = marks.windows(2).map(|w| w[1] - w[0]).max().unwrap();
    assert!(longest < Duration::from_secs(5), "{longest:?}");

    // The pair answers again: the pass reaches the final point, beats, and only then the stream
    // reads what it owes.
    f.chain.hang_unaddressed_logs(false);
    f.chain.fail_wide_logs(None);
    let beat_at = Mutex::new(None);
    let ran = pass::run(&follower, &submitter, &prover, bounds, || {
        *beat_at.lock().unwrap() = Some(Instant::now());
    })
    .await
    .unwrap();
    assert!(ran.caught_up && !ran.provider_failed, "{ran:?}");
    assert!(beat_at.lock().unwrap().is_some());
    assert!(other_rows().await > before);
    assert_eq!(frontier().await.unwrap(), Some(f.chain.latest()));
}

/// GHSA-36gm-47hq-pfx7 (final review B): under a sustained flood that fails every read wider than
/// 16 blocks, the walk settles at a size of at most 16 and widens it again only after
/// `GROW_AFTER` reads in a row, so it pays one failed read per `GROW_AFTER` good ones, not one per
/// good read. Simulated: a failed read costs 30 s (a provider's timeout), a good one 2 s, a pass at
/// the final point waits 2 s, and the chain makes a block every 2 s from a backlog of 300 blocks.
/// The walk catches up (within one settled range of the final point) and keeps pace; widening after
/// every read would cost 30 s per 12 blocks read (0.4 blocks/s), slower than the chain, and it
/// would never catch up.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ghsa_36gm_final_b_under_a_flood_the_walk_settles_and_keeps_pace(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use bezent_evm_endpoint::observe::{Follower, GROW_AFTER, Memory};
    const WIDEST: u64 = 16;
    const FAILED_READ_S: u64 = 30;
    const READ_S: u64 = 2;
    const POLL_S: u64 = 2;
    const BLOCK_S: u64 = 2;
    const SIMULATED_S: u64 = 3_600;
    let f = Fixture::new(pool, connect, 3).await;
    assert_eq!(caught_up(&f).await, Step::CaughtUp { watermark: 2 });
    let memory = Memory::default();
    let follower = || Follower {
        max_range: 100,
        max_ranges_per_step: 1,
        memory: &memory,
        ..f.follower()
    };
    f.chain
        .fail_wide_logs(Some((WIDEST, "a: eth_getLogs: the request timed out")));
    f.advance(300);
    let (mut clock, mut mined) = (0, 0);
    let (mut reads, mut failed, mut sizes) = (0u64, 0u64, Vec::new());
    let mut caught_up_at = None;
    while clock < SIMULATED_S {
        match follower().step().await.unwrap() {
            Step::Read { first, last, .. } => {
                assert!(last - first < WIDEST, "{first}..={last}");
                reads += 1;
                clock += READ_S;
                // Within one settled range of the final point: caught up, as far as a chain that
                // makes a block per read lets it be.
                if f.chain.latest() - last <= WIDEST {
                    caught_up_at.get_or_insert(clock);
                }
            }
            Step::Narrowed { size, .. } => {
                failed += 1;
                sizes.push(size);
                clock += FAILED_READ_S;
            }
            Step::CaughtUp { .. } => {
                caught_up_at.get_or_insert(clock);
                clock += POLL_S;
            }
            other => panic!("{other:?}"),
        }
        // The chain moves on meanwhile.
        let due = clock / BLOCK_S;
        if due > mined {
            f.advance(due - mined);
            mined = due;
        }
    }
    let caught_up_at = caught_up_at.expect("the walk caught up with the chain under the flood");
    assert!(caught_up_at < SIMULATED_S / 2, "{caught_up_at} s");
    // Settled at or under the widest size that reads: after the first halvings from 100, every
    // halving lands there.
    assert!(sizes.iter().skip(3).all(|s| *s <= WIDEST), "{sizes:?}");
    // One failed read per `GROW_AFTER` good ones, after the first halvings: no ping-pong.
    assert!(
        failed <= 3 + reads.div_ceil(GROW_AFTER),
        "{failed} failed reads for {reads} good ones"
    );
    // It keeps pace: at the end it is within one settled range of the final point.
    let watermark = bezent_evm_endpoint::store::watermark(&f.endpoint, NETWORK)
        .await
        .unwrap()
        .unwrap();
    assert!(
        f.chain.latest() - watermark <= WIDEST,
        "{} behind",
        f.chain.latest() - watermark
    );
    assert_eq!(
        f.count("SELECT count(*) FROM observation_ranges WHERE outcome = 'gap'")
            .await,
        0
    );
}

/// GHSA-36gm-47hq-pfx7 (final review C): a range refused for a reason that says nothing about its
/// size (a rate limit, a failed connection, as the transport saw them) is a gap at once, but after
/// `REFUSALS_BEFORE_HALVING` refusals in a row at the same block the next try reads it at half the
/// size, so no kind of failure holds the walk at one size for good. Each refusal is still a gap: the
/// pass does not beat and the next one reads through another pair. A provider's message with the
/// same words is no refusal: the range is halved at once.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ghsa_36gm_final_c_a_range_refused_again_and_again_is_tried_in_halves(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use bezent_evm_endpoint::observe::{Follower, Memory, REFUSALS_BEFORE_HALVING};
    use bezent_evm_endpoint::rpc::Fault;
    assert_eq!(REFUSALS_BEFORE_HALVING, 3);
    let f = Fixture::new(pool, connect, 3).await;
    assert_eq!(caught_up(&f).await, Step::CaughtUp { watermark: 2 });
    for (reason, fault) in [
        ("a: eth_getLogs: HTTP 429", Fault::RateLimited),
        (
            "a: eth_getLogs: transport error: the connection failed",
            Fault::Connect,
        ),
    ] {
        let block = f.chain.latest() + 1;
        f.advance(20);
        f.chain.fail_wide_logs_as(Some((7, reason, fault)));
        let memory = Memory::default();
        let follower = || Follower {
            max_range: 100,
            max_ranges_per_step: 20,
            memory: &memory,
            ..f.follower()
        };
        let mut gaps = Vec::new();
        loop {
            match follower().step().await.unwrap() {
                Step::Gap {
                    first,
                    last,
                    reason: why,
                } => {
                    assert_eq!(first, block, "{reason}");
                    assert!(why.contains(reason), "{why}");
                    gaps.push(last - first + 1);
                }
                Step::Read { .. } => {}
                Step::CaughtUp { watermark } => {
                    assert_eq!(watermark, block + 19, "{reason}");
                    break;
                }
                other => panic!("{reason}: {other:?}"),
            }
            assert!(gaps.len() <= 6, "{reason}: {gaps:?}");
        }
        // Three refusals at 20 blocks, three at 10, then 5 blocks a range read.
        assert_eq!(gaps, [20, 20, 20, 10, 10, 10], "{reason}");
        f.chain.fail_wide_logs(None);
    }

    // The same words in a provider's own message (a JSON-RPC error) are no kind: halved at once.
    let block = f.chain.latest() + 1;
    f.advance(20);
    f.chain.fail_wide_logs_as(Some((
        7,
        "a: eth_getLogs: error -32005: HTTP 429: transport error: the connection failed",
        Fault::Other,
    )));
    let memory = Memory::default();
    let step = Follower {
        max_range: 100,
        memory: &memory,
        ..f.follower()
    }
    .step()
    .await
    .unwrap();
    assert!(
        matches!(step, Step::Narrowed { at, size: 10, .. } if at == block),
        "{step:?}"
    );
    f.chain.fail_wide_logs(None);
}

/// GHSA-36gm-47hq-pfx7 (review rw-36gm, F1): a token that was not watched when the walk read the
/// block of its `Transfer` to the vault, and is admitted (or declared a convertible) at a restart
/// before the other tokens' stream has read that block, still has its arrival recorded. The stream
/// reads every token's transfer, not only the unwatched ones' (`INV-10`'s coordinate dedupe skips
/// what the walk already recorded), so a change of declarations between the walk and the stream
/// loses nothing (`REQ-IN-6`: an arrival MUST NOT be dropped).
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ghsa_36gm_rw36_f1_a_token_admitted_before_the_stream_read_its_arrival_still_records_it(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let mut f = Fixture::new(pool, connect, 3).await;
    let (admitted, convertible) = (Address::repeat_byte(0x5b), Address::repeat_byte(0x5c));
    let h = f.chain.mine();
    for (log_index, token, amount) in [(0, admitted, 11u64), (1, convertible, 22u64)] {
        transfer_log(
            &f.chain,
            h.number,
            log_index,
            tx(h.number as u8),
            token,
            depositor(),
            vault(),
            U256::from(amount),
        );
    }
    f.chain.finalize(h.number);
    // The walk reads the block while neither token is declared: its transfers are no business of
    // the watermark. The stream (it never ran) has not read it yet.
    loop {
        match f.follower().step().await.unwrap() {
            Step::Read { .. } | Step::Narrowed { .. } => continue,
            Step::CaughtUp { .. } => break,
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(observations(&f).await, vec![]);
    // The endpoint restarts with the tokens declared.
    f.declarations.tokens.insert(
        admitted,
        bezent_evm_endpoint::network::Token {
            text: admitted.to_string(),
            asset: common::ASSET.into(),
        },
    );
    f.convertibles.push((convertible, pool_address()));
    other(&f).await;
    let rows = observations(&f).await;
    let found: Vec<(i64, Option<String>)> = rows.iter().map(|r| (r.0, r.3.clone())).collect();
    assert_eq!(
        found,
        vec![
            (h.number as i64, Some("11".to_string())),
            (h.number as i64, Some("22".to_string())),
        ],
        "{rows:?}"
    );
    // The stream passed the block: nothing is left to read, and nothing is read twice.
    other(&f).await;
    assert_eq!(observations(&f).await.len(), 2);
}

/// GHSA-36gm-47hq-pfx7 (review rw-36gm, F3; the earlier review's L1): a range the head clips short
/// (often one block, while the walk is caught up) is no read at the size the walk learned under a
/// flood, so it does not count towards growing that size back. After `GROW_AFTER` of them in a row
/// the size would be doubled with no evidence that it reads, and the next backlog would pay the
/// failed reads again.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ghsa_36gm_rw36_f3_reads_clipped_by_the_head_do_not_grow_the_size_back(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use bezent_evm_endpoint::observe::{Follower, GROW_AFTER, Memory};
    const WIDEST: u64 = 16;
    let f = Fixture::new(pool, connect, 3).await;
    assert_eq!(caught_up(&f).await, Step::CaughtUp { watermark: 2 });
    let memory = Memory::default();
    let follower = || Follower {
        max_range: 100,
        max_ranges_per_step: 1,
        memory: &memory,
        ..f.follower()
    };
    // A backlog that no provider reads wider than `WIDEST` of: the walk narrows to a size that
    // reads, and is caught up with the head at that size (two reads, fewer than `GROW_AFTER`).
    f.chain
        .fail_wide_logs(Some((WIDEST, "a: eth_getLogs: the request timed out")));
    f.advance(30);
    let mut narrowed = 0;
    loop {
        match follower().step().await.unwrap() {
            Step::Narrowed { .. } => narrowed += 1,
            Step::Read { .. } => {}
            Step::CaughtUp { .. } => break,
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(narrowed, 1);
    // Then one block at a time at the head, far more of them than the streak that grows the size.
    for _ in 0..4 * GROW_AFTER {
        f.advance(1);
        let step = follower().step().await.unwrap();
        assert!(
            matches!(step, Step::Read { first, last, .. } if first == last),
            "{step:?}"
        );
    }
    // The next backlog is read at a size that reads, as it was before the walk was caught up: no
    // failed read to learn it again.
    f.advance(300);
    let step = follower().step().await.unwrap();
    assert!(
        matches!(step, Step::Read { first, last, .. } if last - first < WIDEST),
        "the backlog was read at a size grown with no evidence: {step:?}"
    );
}
