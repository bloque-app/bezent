// Copyright (c) 2026 Pagos Cube LLC
// SPDX-License-Identifier: GPL-3.0-or-later
//! T-018-05 (F-018, amendment 0029, proposed): the `Directed` filter, pairing, and the kinds
//! `directed_arrival` and `unpaired_direction` (`AC-A6.6`, `INV-10`, `DEC-12`).
//!
//! A `Directed` log of a declared directing contract pairs with the admitted token's `Transfer`
//! right before it, from its sender to the vault, of its amount. The pair is one observation at
//! the `Transfer`'s coordinate and the `Transfer` is not also an `Arrival`. A `Directed` log with
//! no such pair is `UnpairedDirection`. Providers that disagree on a pair leave a gap. An empty
//! `directing` configuration changes nothing.

mod common;

use alloy::primitives::{Address, B256, U256};
use bezent_evm_endpoint::evm;
use bezent_evm_endpoint::observe::Step;
use bezent_evm_endpoint::rpc::mock::MockChain;
use common::{
    CHAIN_ID, Fixture, declarations, depositor, pool_address, transfer_log, usdc, usdt0, vault,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

type Row = (
    i64,
    i64,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    serde_json::Value,
);

/// The declared directing contract.
fn directing() -> Address {
    Address::repeat_byte(0xd1)
}

/// The recipient on the issuing network: a 32-byte account.
fn account() -> B256 {
    B256::repeat_byte(0x5e)
}

/// The original depositor the caller names: not the sender (`d-refund-dest-swaps`).
fn refund() -> Address {
    Address::repeat_byte(0xb0)
}

fn tx(n: u8) -> B256 {
    B256::repeat_byte(n)
}

#[allow(clippy::too_many_arguments)]
fn directed_log(
    c: &MockChain,
    number: u64,
    log_index: u64,
    tx: B256,
    from: Address,
    sender: Address,
    amount: U256,
    recipient: B256,
) {
    directed_log_refund(
        c,
        number,
        log_index,
        tx,
        from,
        sender,
        amount,
        recipient,
        refund(),
    );
}

/// `Directed(sender, amount, recipient, refund)`: the amount, then the refund address, in data.
#[allow(clippy::too_many_arguments)]
fn directed_log_refund(
    c: &MockChain,
    number: u64,
    log_index: u64,
    tx: B256,
    from: Address,
    sender: Address,
    amount: U256,
    recipient: B256,
    refund: Address,
) {
    let mut data = amount.to_be_bytes::<32>().to_vec();
    data.extend_from_slice(refund.into_word().as_slice());
    c.log(
        number,
        log_index,
        tx,
        u64::from(tx[0]),
        from,
        vec![evm::DIRECTED_TOPIC, sender.into_word(), recipient],
        data,
    );
}

/// What was recorded: block, log index, kind, event, token, amount, sender, detail.
async fn rows(f: &Fixture) -> Vec<Row> {
    sqlx::query_as(
        "SELECT block_number, position_index, kind, detail ->> 'event', token, amount::text, \
           sender, detail FROM observations \
         WHERE network = 'polygon' AND position_kind = 'log' ORDER BY block_number, position_index",
    )
    .fetch_all(&f.admin)
    .await
    .unwrap()
}

async fn caught_up(f: &Fixture) -> Step {
    loop {
        match f.follower().step().await.unwrap() {
            Step::Read { .. } | Step::Narrowed { .. } => continue,
            other => return other,
        }
    }
}

/// A fixture that declares the directing contract from block 1, and a new block to put logs in.
async fn declared(pool: PgPoolOptions, connect: PgConnectOptions) -> (Fixture, u64) {
    let mut f = Fixture::new(pool, connect, 3).await;
    f.directing = vec![(directing(), 1)];
    let block = f.chain.mine().number;
    (f, block)
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ac_a6_6_a_pair_is_one_directed_arrival_at_the_transfers_coordinate_and_never_an_arrival(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (f, block) = declared(pool, connect).await;
    transfer_log(
        &f.chain,
        block,
        4,
        tx(1),
        usdc(),
        depositor(),
        vault(),
        U256::from(700),
    );
    directed_log(
        &f.chain,
        block,
        5,
        tx(1),
        directing(),
        depositor(),
        U256::from(700),
        account(),
    );
    f.advance(2);
    assert!(matches!(caught_up(&f).await, Step::CaughtUp { .. }));
    // A second look records nothing twice (INV-10).
    assert!(matches!(caught_up(&f).await, Step::CaughtUp { .. }));
    let rows = rows(&f).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    let (n, index, kind, event, token, amount, sender, detail) = &rows[0];
    assert_eq!(u64::try_from(*n).unwrap(), block);
    // The Transfer's coordinate, not the Directed log's.
    assert_eq!(*index, 4);
    assert_eq!(kind, "directed_arrival");
    assert_eq!(event, "DirectedArrival");
    assert_eq!(token.as_deref(), Some(usdc().to_string().as_str()));
    assert_eq!(amount.as_deref(), Some("700"));
    assert_eq!(sender.as_deref(), Some(depositor().to_string().as_str()));
    assert_eq!(detail["direction_log"], 5);
    assert_eq!(detail["directing"], directing().to_checksum(None));
    assert_eq!(detail["recipient"], format!("0x{}", "5e".repeat(32)));
    // The refund address the caller named is recorded, and it is not the sender.
    assert_eq!(detail["refund"], refund().to_checksum(None));
    assert_ne!(refund(), depositor());
    // The reserve is still the recipient column, as an arrival's.
    let recipient: Option<String> =
        sqlx::query_scalar("SELECT recipient FROM observations WHERE kind = 'directed_arrival'")
            .fetch_one(&f.admin)
            .await
            .unwrap();
    assert_eq!(recipient.as_deref(), Some(common::vault_text().as_str()));
    assert_eq!(
        f.count("SELECT count(*) FROM observations WHERE kind = 'arrival'")
            .await,
        0
    );
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ac_a6_6_two_deposits_in_one_transaction_are_two_pairs(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (f, block) = declared(pool, connect).await;
    let other = Address::repeat_byte(0xdf);
    let t = tx(2);
    transfer_log(
        &f.chain,
        block,
        0,
        t,
        usdc(),
        depositor(),
        vault(),
        U256::from(5_000_000),
    );
    directed_log(
        &f.chain,
        block,
        1,
        t,
        directing(),
        depositor(),
        U256::from(5_000_000),
        account(),
    );
    transfer_log(
        &f.chain,
        block,
        2,
        t,
        usdc(),
        other,
        vault(),
        U256::from(9_000_000),
    );
    directed_log(
        &f.chain,
        block,
        3,
        t,
        directing(),
        other,
        U256::from(9_000_000),
        B256::repeat_byte(0x6f),
    );
    f.advance(2);
    caught_up(&f).await;
    let rows = rows(&f).await;
    let got: Vec<_> = rows
        .iter()
        .map(|r| (r.1, r.2.as_str(), r.5.as_deref()))
        .collect();
    assert_eq!(
        got,
        [
            (0, "directed_arrival", Some("5000000")),
            (2, "directed_arrival", Some("9000000"))
        ]
    );
    assert_eq!(rows[0].7["direction_log"], 1);
    assert_eq!(rows[1].7["direction_log"], 3);
    assert_eq!(rows[1].7["recipient"], format!("0x{}", "6f".repeat(32)));
}

/// A `Directed` log with no valid pair is `UnpairedDirection`, and the transfer it failed to pair
/// with stays what it is on its own.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ac_a6_6_a_directed_log_with_no_valid_pair_is_unpaired_and_never_an_arrival(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (f, block) = declared(pool, connect).await;
    let other = Address::repeat_byte(0xdf);
    let amount = U256::from(700);
    // 1. No transfer at all (index 0 of its transaction).
    directed_log(
        &f.chain,
        block,
        0,
        tx(3),
        directing(),
        depositor(),
        amount,
        account(),
    );
    // 2. A transfer from someone else than the event's sender.
    transfer_log(&f.chain, block, 1, tx(4), usdc(), other, vault(), amount);
    directed_log(
        &f.chain,
        block,
        2,
        tx(4),
        directing(),
        depositor(),
        amount,
        account(),
    );
    // 3. Another amount.
    transfer_log(
        &f.chain,
        block,
        3,
        tx(5),
        usdc(),
        depositor(),
        vault(),
        amount,
    );
    directed_log(
        &f.chain,
        block,
        4,
        tx(5),
        directing(),
        depositor(),
        U256::from(701),
        account(),
    );
    // 4. Not right before it: another log between.
    transfer_log(
        &f.chain,
        block,
        5,
        tx(6),
        usdc(),
        depositor(),
        vault(),
        amount,
    );
    transfer_log(
        &f.chain,
        block,
        6,
        tx(6),
        usdc(),
        depositor(),
        other,
        U256::from(1),
    );
    directed_log(
        &f.chain,
        block,
        7,
        tx(6),
        directing(),
        depositor(),
        amount,
        account(),
    );
    // 5. A transfer to someone else than the vault.
    transfer_log(
        &f.chain,
        block,
        8,
        tx(7),
        usdc(),
        depositor(),
        other,
        amount,
    );
    directed_log(
        &f.chain,
        block,
        9,
        tx(7),
        directing(),
        depositor(),
        amount,
        account(),
    );
    // 6. A token that is not admitted (a convertible, a token of another issuer).
    transfer_log(
        &f.chain,
        block,
        10,
        tx(8),
        usdt0(),
        depositor(),
        vault(),
        amount,
    );
    directed_log(
        &f.chain,
        block,
        11,
        tx(8),
        directing(),
        depositor(),
        amount,
        account(),
    );
    // 7. A transfer of zero.
    transfer_log(
        &f.chain,
        block,
        12,
        tx(9),
        usdc(),
        depositor(),
        vault(),
        U256::ZERO,
    );
    directed_log(
        &f.chain,
        block,
        13,
        tx(9),
        directing(),
        depositor(),
        U256::ZERO,
        account(),
    );
    // 8. The transfer belongs to the log before, a `Directed` of its own: one transfer, one pair.
    transfer_log(
        &f.chain,
        block,
        14,
        tx(10),
        usdc(),
        depositor(),
        vault(),
        amount,
    );
    directed_log(
        &f.chain,
        block,
        15,
        tx(10),
        directing(),
        depositor(),
        amount,
        account(),
    );
    directed_log(
        &f.chain,
        block,
        16,
        tx(10),
        directing(),
        depositor(),
        amount,
        account(),
    );
    // 9. A Directed log that does not decode.
    f.chain.log(
        block,
        17,
        tx(11),
        11,
        directing(),
        vec![evm::DIRECTED_TOPIC, depositor().into_word()],
        vec![0; 32],
    );
    f.advance(2);
    caught_up(&f).await;
    let got: Vec<_> = rows(&f).await.into_iter().map(|r| (r.1, r.3)).collect();
    let want = [
        (0, "UnpairedDirection"),
        (1, "Arrival"),
        (2, "UnpairedDirection"),
        (3, "Arrival"),
        (4, "UnpairedDirection"),
        (5, "Arrival"),
        (7, "UnpairedDirection"),
        (9, "UnpairedDirection"),
        (10, "ConvertibleArrival"),
        (11, "UnpairedDirection"),
        // A transfer of nothing is never an arrival (GHSA-36gm-47hq-pfx7, F-009 NOTES N4).
        (12, "ZeroTransfer"),
        (13, "UnpairedDirection"),
        (14, "DirectedArrival"),
        (16, "UnpairedDirection"),
        (17, "UnpairedDirection"),
    ];
    let want: Vec<_> = want.into_iter().map(|(i, e)| (i, e.to_owned())).collect();
    assert_eq!(got, want);
    // The anomaly's kind is its own, and nothing binds it: no token, no reserve recipient.
    assert_eq!(
        f.count(
            "SELECT count(*) FROM observations WHERE kind = 'unpaired_direction' \
               AND (recipient IS NOT NULL OR token IS NOT NULL)"
        )
        .await,
        0
    );
    assert_eq!(
        f.count("SELECT count(*) FROM observations WHERE kind = 'unpaired_direction'")
            .await,
        9
    );
}

/// The vault as the directing contract's caller (review of #122, issue #124 item 1): its
/// `Transfer(vault, vault, amount)` right before a `Directed(vault, amount, ...)` adds nothing to
/// the reserve. The transfer stays a `SelfTransfer` and the `Directed` log is recorded as
/// `UnpairedDirection`, which pages, never skipped as if it had paired and never an arrival.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ac_a6_6_inv_10_a_directed_log_after_the_vaults_self_transfer_is_unpaired_not_skipped(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (f, block) = declared(pool, connect).await;
    let amount = U256::from(700);
    transfer_log(&f.chain, block, 0, tx(1), usdc(), vault(), vault(), amount);
    directed_log(
        &f.chain,
        block,
        1,
        tx(1),
        directing(),
        vault(),
        amount,
        account(),
    );
    f.advance(2);
    caught_up(&f).await;
    let rows = rows(&f).await;
    let got: Vec<_> = rows
        .iter()
        .map(|r| (r.1, r.2.clone(), r.3.clone()))
        .collect();
    let want = [
        (0, "self_transfer", "SelfTransfer"),
        (1, "unpaired_direction", "UnpairedDirection"),
    ];
    let want: Vec<_> = want
        .into_iter()
        .map(|(i, k, e)| (i, k.to_owned(), e.to_owned()))
        .collect();
    assert_eq!(got, want);
    let reason = rows[1].7["reason"].as_str().unwrap();
    assert!(reason.contains("the sender is the vault"), "{reason}");
    // The anomaly names the vault as its sender, spelled as the self transfer's.
    assert!(rows[1].6.is_some());
    assert_eq!(rows[1].6, rows[0].6);
    // Nothing of it is an arrival, directed or plain.
    assert_eq!(
        f.count(
            "SELECT count(*) FROM observations \
               WHERE kind IN ('directed_arrival', 'arrival')"
        )
        .await,
        0
    );
}

/// A conversion's output is never a directed arrival (issue #124 item 2, `REQ-CV-2`): the pool that
/// was paid a convertible pays the admitted token to the vault, and a `Directed` log naming the pool
/// and that amount follows it. The transfer stays a `Conversion` and the log is unpaired.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ac_a6_6_req_cv_2_a_directed_log_after_a_conversions_output_is_unpaired(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (f, block) = declared(pool, connect).await;
    let amount = U256::from(998);
    transfer_log(
        &f.chain,
        block,
        0,
        tx(1),
        usdt0(),
        vault(),
        pool_address(),
        U256::from(1_000),
    );
    transfer_log(
        &f.chain,
        block,
        1,
        tx(1),
        usdc(),
        pool_address(),
        vault(),
        amount,
    );
    directed_log(
        &f.chain,
        block,
        2,
        tx(1),
        directing(),
        pool_address(),
        amount,
        account(),
    );
    f.advance(2);
    caught_up(&f).await;
    let got: Vec<_> = rows(&f).await.into_iter().map(|r| (r.1, r.3)).collect();
    let want = [
        (0, "ConversionInput"),
        (1, "Conversion"),
        (2, "UnpairedDirection"),
    ];
    let want: Vec<_> = want.into_iter().map(|(i, e)| (i, e.to_owned())).collect();
    assert_eq!(got, want);
    assert_eq!(
        f.count("SELECT count(*) FROM observations WHERE kind = 'directed_arrival'")
            .await,
        0
    );
}

/// `REQ-AS-11` (issue #124 item 4): the endpoint refuses to start with a directing contract that is
/// an admitted token.
#[test]
fn req_as_11_a_directing_address_that_is_an_admitted_token_is_refused_at_start() {
    let d = declarations();
    assert_eq!(d.check_directing("polygon", &[]), Ok(()));
    assert_eq!(d.check_directing("polygon", &[(directing(), 1)]), Ok(()));
    let why = d
        .check_directing("polygon", &[(directing(), 1), (usdc(), 1)])
        .unwrap_err();
    assert!(why.contains("admitted on polygon"), "{why}");
    assert!(why.contains(&usdc().to_string()), "{why}");
}

/// `d-refund-dest-swaps`: the pair is an arrival only with a refund the contract could have emitted. A
/// zero refund, the vault and the directing contract are the addresses it refuses, so a `Directed` log
/// naming one is an anomaly (`UnpairedDirection`), never an arrival and never bindable. A refund that is
/// the sender is fine.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn d_refund_dest_swaps_a_refused_refund_is_unpaired_and_a_named_one_is_recorded(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (f, block) = declared(pool, connect).await;
    let amount = U256::from(700);
    let cases = [
        (1u8, Address::ZERO),
        (2, vault()),
        (3, directing()),
        (4, depositor()),
    ];
    for (i, (n, refund)) in cases.into_iter().enumerate() {
        let at = 2 * i as u64;
        transfer_log(
            &f.chain,
            block,
            at,
            tx(n),
            usdc(),
            depositor(),
            vault(),
            amount,
        );
        directed_log_refund(
            &f.chain,
            block,
            at + 1,
            tx(n),
            directing(),
            depositor(),
            amount,
            account(),
            refund,
        );
    }
    f.advance(2);
    caught_up(&f).await;
    let rows = rows(&f).await;
    let got: Vec<_> = rows.iter().map(|r| (r.1, r.3.clone())).collect();
    let want = [
        (0, "Arrival"),
        (1, "UnpairedDirection"),
        (2, "Arrival"),
        (3, "UnpairedDirection"),
        (4, "Arrival"),
        (5, "UnpairedDirection"),
        (6, "DirectedArrival"),
    ];
    let want: Vec<_> = want.into_iter().map(|(i, e)| (i, e.to_owned())).collect();
    assert_eq!(got, want);
    // The sender may be its own refund: recorded as named.
    assert_eq!(rows[6].7["refund"], depositor().to_checksum(None));
    // The refused ones keep the refund in the detail, for the page that follows.
    assert_eq!(rows[5].7["refund"], directing().to_checksum(None));
}

/// `DEC-12`: a pair one provider does not report whole is a gap, and nothing of it is recorded.
/// Provider `a` reports the pair; provider `b` lacks the `Directed` log (or the `Transfer`).
async fn disagree(pool: PgPoolOptions, connect: PgConnectOptions, lacks_transfer: bool) {
    let a = MockChain::new(CHAIN_ID, 3);
    let b = a.fork();
    let h = a.mine();
    b.mine();
    b.replace_with(a.header_at(h.number));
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
    directed_log(
        &a,
        h.number,
        1,
        tx(1),
        directing(),
        depositor(),
        U256::from(5),
        account(),
    );
    if lacks_transfer {
        directed_log(
            &b,
            h.number,
            1,
            tx(1),
            directing(),
            depositor(),
            U256::from(5),
            account(),
        );
    } else {
        transfer_log(
            &b,
            h.number,
            0,
            tx(1),
            usdc(),
            depositor(),
            vault(),
            U256::from(5),
        );
    }
    a.finalize(h.number);
    b.finalize(h.number);
    let mut f = Fixture::with_chains(pool, connect, a, b).await;
    f.directing = vec![(directing(), 1)];
    let Step::Gap { reason, .. } = caught_up(&f).await else {
        panic!("not a gap");
    };
    assert!(reason.contains("DEC-12"), "{reason}");
    assert!(rows(&f).await.is_empty());
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn dec_12_a_provider_that_lacks_the_directed_log_leaves_a_gap(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    disagree(pool, connect, false).await;
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn dec_12_a_provider_that_lacks_the_transfer_leaves_a_gap(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    disagree(pool, connect, true).await;
}

/// Empty configuration changes nothing: a `Directed` log is not read, and the transfer is the
/// `Arrival` it always was.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ac_a6_6_empty_directing_changes_nothing(pool: PgPoolOptions, connect: PgConnectOptions) {
    let f = Fixture::new(pool, connect, 3).await;
    assert!(f.directing.is_empty());
    let block = f.chain.mine().number;
    transfer_log(
        &f.chain,
        block,
        0,
        tx(1),
        usdc(),
        depositor(),
        vault(),
        U256::from(700),
    );
    directed_log(
        &f.chain,
        block,
        1,
        tx(1),
        directing(),
        depositor(),
        U256::from(700),
        account(),
    );
    f.advance(2);
    caught_up(&f).await;
    let got: Vec<_> = rows(&f).await.into_iter().map(|r| (r.1, r.3)).collect();
    assert_eq!(got, [(0, "Arrival".to_owned())]);
}

/// A `Directed` log of an address that is not declared is not read; one below the declaration's
/// first block counts as nothing, and its transfer is an `Arrival`.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ac_a6_6_only_a_declared_contract_from_its_first_block_directs(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let mut f = Fixture::new(pool, connect, 3).await;
    let early = f.chain.mine().number;
    let late = f.chain.mine().number;
    f.directing = vec![(directing(), late)];
    let stranger = Address::repeat_byte(0xee);
    for (block, at) in [(early, directing()), (late, stranger)] {
        transfer_log(
            &f.chain,
            block,
            0,
            tx(1),
            usdc(),
            depositor(),
            vault(),
            U256::from(700),
        );
        directed_log(
            &f.chain,
            block,
            1,
            tx(1),
            at,
            depositor(),
            U256::from(700),
            account(),
        );
    }
    f.advance(2);
    caught_up(&f).await;
    let got: Vec<_> = rows(&f).await.into_iter().map(|r| (r.0, r.3)).collect();
    assert_eq!(
        got,
        [
            (i64::try_from(early).unwrap(), "Arrival".to_owned()),
            (i64::try_from(late).unwrap(), "Arrival".to_owned())
        ]
    );
}
