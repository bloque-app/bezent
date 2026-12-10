// Copyright (c) 2026 Pagos Cube LLC
// SPDX-License-Identifier: GPL-3.0-or-later
//! Following the finalized head and recording what reaches and leaves the vault (`T-009-02`,
//! `T-009-03`, `T-009-05`; `REQ-OB-1` to `REQ-OB-5`, `REQ-IN-1`, `REQ-IN-3`, `REQ-IN-6`,
//! `REQ-CV-2`, `REQ-CV-4`, `AC-D2.3`, `AC-C1.3`, `INV-10`, `INV-14`; PLAN `DEC-8`, `DEC-12`).
//!
//! **Finality rule** (`REQ-OB-1`): the network's own `finalized` tag (on Polygon PoS, Heimdall's
//! milestones), never a count of confirmations. Both providers are read; the final point is the
//! lower of their finalized heads, with the hash both report at that height (`DEC-12`). The
//! endpoint reads only blocks at or below it, so every observation is final when it is recorded,
//! and its outcome `final` is written with it, under that point, which is also recorded in
//! `final_heads` (`REQ-OB-2`, `REQ-OB-5`). An arrival seen before finality is not recorded at all
//! (`AC-A2.1`); one in a block that is replaced before finality never reaches a final range
//! (`AC-A2.3`). `REQ-OB-4`'s re-checks before finality therefore do not arise here.
//!
//! **The hash is re-checked** (`REQ-OB-2`): every log's block hash must be the hash both providers
//! give for its height at the final point; a log with another hash (a provider serving a replaced
//! block) fails the range.
//!
//! **Contiguous ranges** (`REQ-OB-3`, `AC-D2.3`): each step reads from the watermark to the final
//! point in ranges of at most `max_range` blocks, and records each range with its observations in
//! one transaction. A range that fails is read again in halves, down to one block, whatever the
//! failure, unless no connection to a provider could be made or a provider limits the rate
//! ([`Fault::size_cannot_help`], told by the transport's kind of failure, never by its text): a
//! provider that cannot answer a heavy range answers with a cap, a timeout, a 5xx or words of its
//! own, and only halving tells them apart (GHSA-36gm-47hq-pfx7, final review H1, C). Each halving
//! ends the step ([`Step::Narrowed`]) and the next step goes on at the halved size, which
//! [`Memory`] keeps from pass to pass; [`GROW_AFTER`] ranges read in a row at one size double it,
//! back up to `max_range`, so a flood that fails every range wider than some size has the walk
//! settle at or under it instead of failing every other read (final review B). So a range that
//! fails costs at most `halvings(max_range)` more reads (7 at 100 blocks) before it is read or is
//! one block. A block that cannot be read alone, and a range no provider could be connected to, is
//! recorded as a **gap**, and the step stops there; the next step reads it again, which is how the
//! gap is filled from history. A range refused [`REFUSALS_BEFORE_HALVING`] times in a row at the
//! same block (a failed connection, a rate limit) is still a gap, but the next try reads it at
//! half the size, so no kind of failure holds the walk at one size for good (final review C). The
//! store refuses a read range that starts past the watermark, so nothing moves past a gap.
//!
//! **Only what no stranger can multiply holds the watermark** (GHSA-36gm-47hq-pfx7): the queries
//! the watermark waits for name their contracts, the admitted origin tokens and the admitted
//! convertibles (their `Transfer`s to and from the vault), the directing contracts and the admitted
//! tokens (`Directed`, `Upgraded`). The emitter is anyone's to call, so its `Reference`s are taken
//! there only from the receipts of the transactions in which the vault sent a token, which is all a
//! payout's pairing (`INV-14`) and a proof (F-009 NOTES 13) look at. The vault's `Transfer`s **out**
//! are read for every token ever admitted on the network (`admitted_token_history`, migration
//! 0152), not only those admitted now, so a token since removed still keeps a payout's proof
//! unknown when the vault moved it beside the payout's reference (S1). Only the receipt's
//! references and the vault's transfers out of those tokens are compared between the providers.
//!
//! **Other tokens** (`REQ-IN-6`): a token that is not watched still reaches the vault, and is an
//! unassociated arrival a refund may name. Its `Transfer`s to the vault (not those of nothing; of any
//! token, for a token declared since the walk read the block left its arrival to this stream, and
//! the coordinate dedupe skips what the walk recorded, review rw-36gm F1), and
//! the emitter's bare `Reference`s, are read by a stream of their own, up to the watermark and
//! never past it, recorded in `other_token_ranges` (migration 0152), never in `observation_ranges`.
//! A range it cannot read is a gap there, which it passes and tries again an hour later, at most
//! one gap a pass; a gap of more than one block that fails again is split in two halves, each a
//! gap of its own (final review L2), and a one-block gap is tried until its declared number of
//! tries is spent; then it is given up and recorded as a read anomaly a person sees
//! (`ops_observables()`). Nothing in it holds the watermark, an arrival of an admitted token, or a
//! proof. The stream is not part of [`Follower::step`]: the loop runs it
//! ([`Follower::step_other`]) after the payouts and the proofs, and only in a pass that reached the
//! final point (final review A). Its budget is a time after which
//! it starts no read; a read already started runs to its end or to [`OtherBounds::read_limit`], and
//! either way is recorded, as a range read or as a gap's try (final review M1). How far it lags the
//! watermark is `ops_observables()`'s `other_token_lag_blocks`. A `Transfer` from the vault of a
//! token never admitted is not read: bezent never moves one, and anyone can emit one.
//!
//! **What is observed** (one observation per log, at its coordinate, recorded once, `INV-10`):
//!
//! | Event | Log | Meaning |
//! |---|---|---|
//! | `Arrival` | an admitted origin token's `Transfer` into the vault | waits unassociated until a deposit names it (`REQ-IN-3`) |
//! | `Conversion` | the origin token's `Transfer` into the vault from a declared pool, in a transaction where the vault paid that pool's convertible, amount above zero | the converted output, with both amounts (`REQ-CV-2`) |
//! | `ConversionInput` | the vault's `Transfer` of a convertible to its declared pool, in such a transaction | the conversion's input |
//! | `ConvertibleArrival` | an admitted convertible's `Transfer` into the vault | itemised, never reserve (`REQ-CV-4`) |
//! | `OtherArrival` | any other token's `Transfer` into the vault, amount above zero (read apart: "Other tokens") | unassociated, with an owner (`REQ-IN-6`) |
//! | `DirectedArrival` | an admitted origin token's `Transfer` into the vault, **immediately** followed in the same transaction by a declared directing contract's `Directed` log naming the same sender and amount (F-018, `AC-A6.6`) | one observation at the `Transfer`'s coordinate, never also an `Arrival`; sender, amount, and in the detail the issuing network's recipient and the refund address the caller named (`d-refund-dest-swaps`) |
//! | `UnpairedDirection` | a declared directing contract's `Directed` log with no such `Transfer` before it | an anomaly: recorded at the log, never an arrival, never bindable |
//! | `TokenUpgraded` | an admitted origin token's `Upgraded(address)` (EIP-1967): its implementation changed (F-018, T-018-11) | recorded at the log with the token and the new implementation, never a movement, never bindable; the core pages it |
//! | `Payout` | the vault's `Transfer` of an origin token, amount above zero, to an address that is not the vault, **immediately** followed in the same transaction by the emitter's `Reference` | a payout leg: reference, token, amount, sender and recipient from the transfer (`INV-14`, `AC-C1.3`; F-008 NOTES) |
//! | `Outflow`, `ZeroTransfer`, `SelfTransfer` | any other `Transfer` out of the vault; a `ZeroTransfer` also a watched token's `Transfer` of nothing into the vault (F-009 NOTES, N4) | never a payout, never an arrival; a self transfer and a zero transfer have no `recipient` column (it is in the detail), so no deposit can bind them |
//! | `UnpairedReference` | an emitter's `Reference` not paired as above (a bare emit) | never a payout |
//! | `UndecodedTransfer` | a `Transfer` topic at the vault that is not an ERC-20 transfer | recorded, never a movement |
//!
//! An undecodable `Transfer` is recorded, not a gap: anyone can send the vault a token whose events
//! bezent does not read, and a gap would stop observation for good. An amount above the store's
//! domain (`u128`) is recorded with no amount and its text in the detail, for the same reason. The
//! endpoint decides nothing: it writes no transfer state.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use alloy::primitives::{Address, B256, U256};
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::evm::{self, DIRECTED_TOPIC, REFERENCE_TOPIC, TRANSFER_TOPIC, UPGRADED_TOPIC};
use crate::fee;
use crate::network::Declarations;
use crate::pair::{Pair, Read};
use crate::reserve;
use crate::rpc::{Fault, Header, Log, LogQuery, REQUEST_TIMEOUT, Rpc};
use crate::store::{self, Head, hex0x, i64_of};

/// One observation to record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observed {
    /// The log it is at.
    pub log: Log,
    /// Its block's time, in seconds since the Unix epoch.
    pub time: u64,
    /// What it is (the module documentation's table).
    pub event: &'static str,
    /// The token, as the store spells it.
    pub token: Option<String>,
    /// The amount in the token's minor units, a decimal string; `None` above `u128`.
    pub amount: Option<String>,
    /// Who sent it.
    pub sender: Option<String>,
    /// Who received it.
    pub recipient: Option<String>,
    /// The on-chain reference it carries.
    pub reference: Option<B256>,
    /// The network's own data.
    pub detail: Value,
}

/// The store's `observations.kind` for an event of the table above (migration 0034, issue #30;
/// F-002 NOTES): the endpoint says what each observation is, once, and the store's rules read it.
/// `ZeroTransfer`, `UnpairedReference`, `UndecodedReference`, `UndecodedTransfer` and anything not
/// listed are `other`, which nothing binds.
pub fn kind(event: &str) -> &'static str {
    match event {
        "Arrival" => "arrival",
        "DirectedArrival" => "directed_arrival",
        "UnpairedDirection" => "unpaired_direction",
        "TokenUpgraded" => "token_upgrade",
        "OtherArrival" => "other_arrival",
        "ConvertibleArrival" => "convertible_arrival",
        "Conversion" => "conversion_output",
        "ConversionInput" => "conversion_input",
        "Payout" => "payout_leg",
        "Outflow" => "outflow",
        "SelfTransfer" => "self_transfer",
        _ => "other",
    }
}

/// What the vault's observer knows of the network: the vault, the emitter, what is admitted.
#[derive(Clone, Debug)]
pub struct Watch<'a> {
    /// The vault.
    pub vault: Address,
    /// The reference emitter.
    pub emitter: Address,
    /// The store's declarations: the vault's spelling and the admitted origin tokens.
    pub declarations: &'a Declarations,
    /// The admitted convertibles and their declared pools (F-008, "Pinned pools").
    pub convertibles: &'a [(Address, Address)],
    /// The delivery account (the lane's address), whose native balance is the network's fee
    /// position (`REQ-ST-6`, [`crate::fee`]).
    pub delivery: Address,
    /// The declared directing contracts and the first block whose `Directed` events count
    /// (F-018). Empty by default, and empty changes nothing.
    pub directing: &'a [(Address, u64)],
}

/// An address as bezent writes it: the store's spelling for the vault and the admitted tokens,
/// EIP-55 for any other.
fn spell(w: &Watch<'_>, a: Address) -> String {
    if a == w.vault {
        w.declarations.vault_text.clone()
    } else if let Some(t) = w.declarations.tokens.get(&a) {
        t.text.clone()
    } else {
        a.to_checksum(None)
    }
}

fn amount_text(v: U256) -> Option<String> {
    u128::try_from(v).ok().map(|a| a.to_string())
}

impl Watch<'_> {
    /// The tokens the watermark reads the `Transfer`s of: the admitted origin tokens and the
    /// admitted convertibles, sorted. Any other token's are read apart ([`Follower::step`]).
    pub fn watched_tokens(&self) -> Vec<Address> {
        let mut tokens: Vec<Address> = self
            .declarations
            .tokens
            .keys()
            .copied()
            .chain(self.convertibles.iter().map(|(t, _)| *t))
            .collect();
        tokens.sort();
        tokens.dedup();
        tokens
    }

    fn pool_of(&self, convertible: Address) -> Option<Address> {
        self.convertibles
            .iter()
            .find(|(t, _)| *t == convertible)
            .map(|(_, p)| *p)
    }

    /// The observations of one transaction's logs at the vault, ordered by log index.
    pub fn classify(&self, logs: &[Log], time: u64) -> Vec<Observed> {
        let transfers: Vec<Option<(Address, Address, U256)>> = logs
            .iter()
            .map(|l| {
                (l.topics.first() == Some(&TRANSFER_TOPIC))
                    .then(|| evm::decode_transfer(&l.topics, &l.data))
                    .flatten()
            })
            .collect();
        // The pools this transaction paid a convertible to, and the convertibles they took. A
        // payment of nothing is none: anyone can make the vault's token emit a `transferFrom` of
        // zero, and it would make a donation from the pool look like a conversion's output
        // (GHSA-36gm-47hq-pfx7).
        let paid: Vec<(Address, Address)> = logs
            .iter()
            .zip(&transfers)
            .filter_map(|(l, t)| {
                let (from, to, value) = (*t)?;
                (from == self.vault && !value.is_zero() && self.pool_of(l.address) == Some(to))
                    .then_some((to, l.address))
            })
            .collect();
        let converted_from: Vec<Address> = logs
            .iter()
            .zip(&transfers)
            .filter_map(|(l, t)| {
                let (from, to, _) = (*t)?;
                (to == self.vault
                    && from != self.vault
                    && self.declarations.tokens.contains_key(&l.address)
                    && paid.iter().any(|(pool, _)| *pool == from))
                .then_some(from)
            })
            .collect();
        // F-018: the `Directed` logs of a declared directing contract (from its first block), and
        // for each the `Transfer` it pairs with: the log right before it, the admitted token's
        // transfer from its sender to the vault of its amount, above zero, and not a conversion's
        // output. The pair is read once, at the transfer.
        let is_directed = |l: &Log| {
            l.topics.first() == Some(&DIRECTED_TOPIC)
                && self.directing.iter().any(|(a, _)| *a == l.address)
        };
        let directed_counts = |l: &Log| {
            self.directing
                .iter()
                .any(|(a, from)| *a == l.address && l.block_number >= *from)
        };
        let mut pair_of: BTreeMap<usize, (usize, B256, Address)> = BTreeMap::new();
        for (d, l) in logs.iter().enumerate() {
            if !(is_directed(l) && directed_counts(l)) {
                continue;
            }
            let Some((sender, amount, recipient, refund)) =
                evm::decode_directed(&l.topics, &l.data)
            else {
                continue;
            };
            let Some(t) = d.checked_sub(1) else { continue };
            let (before, Some((from, to, value))) = (&logs[t], transfers[t]) else {
                continue;
            };
            if before.log_index + 1 == l.log_index
                && before.tx_hash == l.tx_hash
                && self.declarations.tokens.contains_key(&before.address)
                && from == sender
                // The vault's own transfer to itself adds nothing to the reserve: its `Directed`
                // is unpaired, recorded and paged, never skipped as a `SelfTransfer`'s pair.
                && from != self.vault
                && to == self.vault
                && value == amount
                && !amount.is_zero()
                && !converted_from.contains(&from)
                // The guards the contract applies, and the store applies again: never a zero
                // refund, the vault, or the directing contract itself (`d-refund-dest-swaps`).
                && !refund.is_zero()
                && refund != self.vault
                && refund != l.address
            {
                pair_of.insert(t, (d, recipient, refund));
            }
        }
        let payout_at = |i: usize| -> Option<B256> {
            let (l, (from, to, amount)) = (&logs[i], transfers[i]?);
            let next = logs.get(i + 1)?;
            (from == self.vault
                && to != self.vault
                && !amount.is_zero()
                && self.declarations.tokens.contains_key(&l.address)
                && next.address == self.emitter
                && next.log_index == l.log_index + 1
                && next.tx_hash == l.tx_hash)
                .then(|| evm::decode_reference(&next.topics, &next.data))
                .flatten()
        };

        let mut out = Vec::new();
        let mut paired = Vec::new();
        for (i, l) in logs.iter().enumerate() {
            let base = json!({
                "tx_hash": l.tx_hash,
                "tx_index": l.tx_index,
                "emitter": l.address,
            });
            let mut o = Observed {
                log: l.clone(),
                time,
                event: "",
                token: None,
                amount: None,
                sender: None,
                recipient: None,
                reference: None,
                detail: base,
            };
            if l.address == self.emitter && l.topics.first() == Some(&REFERENCE_TOPIC) {
                if paired.contains(&l.log_index) {
                    continue;
                }
                o.event = "UnpairedReference";
                o.reference = evm::decode_reference(&l.topics, &l.data);
                if o.reference.is_none() {
                    o.event = "UndecodedReference";
                    o.detail["topics"] = json!(l.topics);
                    o.detail["data"] = json!(hex0x(&l.data));
                }
                out.push(o);
                continue;
            }
            if is_directed(l) {
                if !directed_counts(l) || pair_of.values().any(|(d, _, _)| *d == i) {
                    // Before the declaration's first block, read as nothing; or paired, and
                    // recorded at its transfer.
                    continue;
                }
                o.event = "UnpairedDirection";
                o.detail["directing"] = json!(l.address.to_checksum(None));
                match evm::decode_directed(&l.topics, &l.data) {
                    Some((sender, amount, recipient, refund)) => {
                        o.sender = Some(spell(self, sender));
                        o.amount = amount_text(amount);
                        if o.amount.is_none() {
                            o.detail["amount_text"] = json!(amount.to_string());
                        }
                        o.detail["recipient"] = json!(hex0x(recipient.as_slice()));
                        o.detail["refund"] = json!(refund.to_checksum(None));
                        o.detail["reason"] = json!(if sender == self.vault {
                            "the sender is the vault: a transfer from the vault to itself adds \
                             nothing to the reserve"
                        } else {
                            "no admitted-token transfer from the sender to the vault of this \
                             amount immediately before it, or a refund the contract refuses"
                        });
                    }
                    None => {
                        o.detail["reason"] = json!("not a Directed event in its shape");
                        o.detail["topics"] = json!(l.topics);
                        o.detail["data"] = json!(hex0x(&l.data));
                    }
                }
                out.push(o);
                continue;
            }
            if l.topics.first() == Some(&UPGRADED_TOPIC)
                && self.declarations.tokens.contains_key(&l.address)
            {
                // F-018: an admitted token's implementation changed. Recorded, with the token and
                // the new implementation in the detail; never a movement.
                o.event = "TokenUpgraded";
                o.detail["token"] = json!(spell(self, l.address));
                match evm::decode_upgraded(&l.topics, &l.data) {
                    Some(implementation) => {
                        o.detail["implementation"] = json!(implementation.to_checksum(None));
                    }
                    None => {
                        o.detail["reason"] = json!("not an Upgraded event in its shape");
                        o.detail["topics"] = json!(l.topics);
                        o.detail["data"] = json!(hex0x(&l.data));
                    }
                }
                out.push(o);
                continue;
            }
            let Some((from, to, value)) = transfers[i] else {
                o.event = "UndecodedTransfer";
                o.detail["topics"] = json!(l.topics);
                o.detail["data"] = json!(hex0x(&l.data));
                out.push(o);
                continue;
            };
            o.token = Some(spell(self, l.address));
            o.amount = amount_text(value);
            if o.amount.is_none() {
                o.detail["amount_text"] = json!(value.to_string());
            }
            o.sender = Some(spell(self, from));
            o.recipient = Some(spell(self, to));
            let admitted = self.declarations.tokens.contains_key(&l.address);
            o.event = if from == self.vault && to == self.vault {
                // Nothing arrived. The recipient is in the detail, not the column: a deposit
                // request binds an observation by its token and its recipient (the reserve), so
                // a self transfer must never look like an arrival (INV-6, INV-14).
                o.recipient = None;
                o.detail["to"] = json!(spell(self, to));
                "SelfTransfer"
            } else if to == self.vault && value.is_zero() {
                // Nothing arrived either (F-009 NOTES, N4): anyone can make a token emit a
                // `Transfer` of zero to the vault. Never an arrival, and, as a self transfer, no
                // `recipient` column, so no deposit or refund can bind it.
                o.recipient = None;
                o.detail["to"] = json!(spell(self, to));
                "ZeroTransfer"
            } else if to == self.vault {
                if let Some(&(d, recipient, refund)) = pair_of.get(&i) {
                    // F-018: a directed arrival, at this transfer's coordinate, and not an
                    // `Arrival`. The recipient column stays the reserve, as an arrival's; the
                    // issuing network's recipient is in the detail.
                    o.detail["directing"] = json!(logs[d].address.to_checksum(None));
                    o.detail["direction_log"] = json!(logs[d].log_index);
                    o.detail["recipient"] = json!(hex0x(recipient.as_slice()));
                    o.detail["refund"] = json!(refund.to_checksum(None));
                    "DirectedArrival"
                } else if admitted && converted_from.contains(&from) {
                    let input = logs.iter().zip(&transfers).find(|(il, it)| {
                        matches!(it, Some((f, t, _)) if *f == self.vault && *t == from
                            && self.pool_of(il.address) == Some(from))
                    });
                    if let Some((il, Some((_, _, amount_in)))) = input {
                        o.detail["conversion"] = json!({
                            "pool": from,
                            "token_in": spell(self, il.address),
                            "amount_in": amount_text(*amount_in),
                            "log_index_in": il.log_index,
                        });
                    }
                    "Conversion"
                } else if admitted {
                    "Arrival"
                } else if self.pool_of(l.address).is_some() {
                    "ConvertibleArrival"
                } else {
                    "OtherArrival"
                }
            } else if from == self.vault {
                if let Some(reference) = payout_at(i) {
                    paired.push(l.log_index + 1);
                    o.reference = Some(reference);
                    o.detail["reference_log_index"] = json!(l.log_index + 1);
                    "Payout"
                } else if value.is_zero() {
                    "ZeroTransfer"
                } else if self.pool_of(l.address) == Some(to)
                    && logs.iter().zip(&transfers).any(|(ol, ot)| {
                        matches!(ot, Some((f, t, _)) if *f == to && *t == self.vault)
                            && self.declarations.tokens.contains_key(&ol.address)
                    })
                {
                    "ConversionInput"
                } else {
                    "Outflow"
                }
            } else {
                // Neither from nor to the vault: not what the queries ask for.
                continue;
            };
            out.push(o);
        }
        for o in &mut out {
            o.detail["event"] = json!(o.event);
        }
        out
    }
}

/// What one step did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Every final block is read; the watermark is the final point.
    CaughtUp {
        /// The watermark.
        watermark: u64,
    },
    /// Blocks `first` to `last` were read and recorded.
    Read {
        /// First block.
        first: u64,
        /// Last block.
        last: u64,
        /// Observations recorded.
        observations: usize,
    },
    /// The range from `at` failed for a reason a smaller range may not have (anything but a failed
    /// connection or a rate limit): nothing was recorded for it, and the next step reads from `at`
    /// in ranges of `size` blocks (GHSA-36gm-47hq-pfx7). The walk is moving: it is one block at
    /// most `halvings(max_range)` such steps later.
    Narrowed {
        /// The range's first block, the watermark's next.
        at: u64,
        /// The size the next step reads, at least 1.
        size: u64,
        /// Why the range failed.
        reason: String,
    },
    /// Blocks `first` to `last` could not be read: a visible gap, after whatever was read before.
    Gap {
        /// First block of the gap.
        first: u64,
        /// Last block of the gap.
        last: u64,
        /// Why.
        reason: String,
    },
    /// No final point both providers agree on: nothing was recorded (`DEC-12`).
    Unavailable(String),
}

/// Why a range could not be read, and whether reading it again in halves may help.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    /// The reason, recorded with a gap.
    pub reason: String,
    /// Whether the range is read again in halves: every failure of a provider but a failed
    /// connection or a rate limit ([`Fault::size_cannot_help`]), every disagreement (`DEC-12`), and
    /// every answer that cannot be used (a removed log, a log at another hash), since a smaller
    /// range leaves the block that fails alone and reads the rest (GHSA-36gm-47hq-pfx7, final
    /// review H1).
    pub split: bool,
    /// Whether a provider refused the request for a reason that says nothing about its size, as the
    /// transport saw it (a failed connection, a rate limit: [`Fault::size_cannot_help`]). Such a
    /// range is a gap at once; the walk halves it only after [`REFUSALS_BEFORE_HALVING`] in a row
    /// at the same block (final review C).
    pub refused: bool,
}

impl Failure {
    /// A failure that halving cannot help, and no provider's refusal: the store failed.
    pub fn whole(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            split: false,
            refused: false,
        }
    }

    /// A failure a smaller range may not have: the range is read again in halves.
    pub fn narrow(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            split: true,
            refused: false,
        }
    }

    /// From a cross-checked read: by the transport's kind of failure, never by the words, which
    /// can be a provider's own (final review C).
    pub fn of(e: Read) -> Self {
        let refused = match &e {
            Read::Disagree(_) => false,
            Read::Unavailable(_, fault) => Fault::size_cannot_help(*fault),
        };
        Self {
            reason: e.to_string(),
            split: !refused,
            refused,
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reason)
    }
}

/// How many ranges the walk reads in a row at one size before it doubles the size (final review
/// B). A flood that fails every range wider than some size `n` then costs one failed read per
/// `GROW_AFTER` good ones once the walk has settled at or under `n`, not one per good read: at 30 s
/// a failed read and `n` = 16, the walk reads about 48 blocks per 38 s (1.3 blocks/s) where it read
/// 12 per 32 s (0.4 blocks/s), slower than Polygon's 0.5.
pub const GROW_AFTER: u64 = 4;

/// How many times in a row a range from the same block may be refused for a reason that says
/// nothing about its size (a failed connection, a rate limit) before the walk tries it at half the
/// size anyway (final review C). Each is still a gap, and the next pass reads through another pair.
pub const REFUSALS_BEFORE_HALVING: u64 = 3;

/// What the follower keeps from one pass to the next in one running endpoint (GHSA-36gm-47hq-pfx7):
/// the size the walk reads its next range at, so a range narrowed for a failure is not widened again
/// before [`GROW_AFTER`] reads in a row succeed at it (final review B); how many times in a row the
/// same block was refused (final review C); and where the other tokens' stream's search for a gap
/// to retry goes on. Lost at a restart, which starts again at `max_range` and at the lowest gap.
#[derive(Debug, Default)]
pub struct Memory {
    /// The walk's next range size; 0 is `max_range`.
    size: AtomicU64,
    /// Ranges read in a row at that size.
    streak: AtomicU64,
    /// The block the walk was last refused at, and how many times in a row.
    refused: Mutex<Option<(u64, u64)>>,
    /// The last gap the search reached (its first and last block), `None` from the start.
    gap_after: Mutex<Option<(u64, u64)>>,
}

impl Memory {
    fn size(&self, full: u64) -> u64 {
        match self.size.load(Ordering::Relaxed) {
            0 => full,
            s => s.min(full),
        }
    }

    /// A new size, with no read at it yet.
    fn set_size(&self, size: u64) {
        self.size.store(size.max(1), Ordering::Relaxed);
        self.streak.store(0, Ordering::Relaxed);
    }

    /// One more range read at the current size: how many in a row now.
    fn read_one(&self) -> u64 {
        self.streak.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// A failure: the streak starts again.
    fn break_streak(&self) {
        self.streak.store(0, Ordering::Relaxed);
    }

    /// One more refusal of a range from `at`: how many in a row there now.
    fn refused_at(&self, at: u64) -> u64 {
        let mut r = self
            .refused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let n = match *r {
            Some((block, n)) if block == at => n + 1,
            _ => 1,
        };
        *r = Some((at, n));
        n
    }

    /// Anything but a refusal: the count starts again.
    fn clear_refusals(&self) {
        *self
            .refused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    fn gap_after(&self) -> Option<(u64, u64)> {
        *self
            .gap_after
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn set_gap_after(&self, at: Option<(u64, u64)>) {
        *self
            .gap_after
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = at;
    }
}

/// The other tokens' stream's bounds for one pass (final review M1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OtherBounds {
    /// After this much wall-clock time the stream starts no read. A read already started is not cut
    /// by it.
    pub budget: Duration,
    /// The most one read may take, from its start (its requests, to both providers, and the block
    /// headers of its logs). A read cut by it is recorded as a failed try of its range, never
    /// dropped: [`OTHER_READ_LIMIT`] in the service.
    pub read_limit: Duration,
    /// How many tries a one-block gap gets before it is given up.
    pub max_tries: u64,
}

/// One read of the other tokens' stream may take this long: two requests that each time out
/// ([`REQUEST_TIMEOUT`]), one to each provider, and a margin. With the largest budget the
/// configuration allows (50 s) the stream ends within the health allowance (120 s).
pub const OTHER_READ_LIMIT: Duration = Duration::from_secs(2 * REQUEST_TIMEOUT.as_secs() + 5);

/// How many gaps of the other tokens' stream one search looks at, at most (final review L3): the
/// search goes on from where the last one stopped ([`Memory`]), so its cost per pass never grows
/// with the gaps already filled or given up.
pub const GAP_SEARCH: u64 = 256;

/// Follows one network's final point. See the module documentation.
pub struct Follower<'a, R> {
    /// The two providers.
    pub pair: &'a Pair<R>,
    /// The store, as the EVM endpoint's role.
    pub pool: &'a PgPool,
    /// The network id.
    pub network: &'a str,
    /// What is watched.
    pub watch: Watch<'a>,
    /// The first block to read.
    pub start_block: u64,
    /// The most blocks one range covers.
    pub max_range: u64,
    /// The most ranges one [`Follower::step`] reads before it returns [`Step::Read`] (at least 1;
    /// amendment 0032, A5): the loop that calls `step` beats the health check after each, so a long
    /// backlog is walked in steps, not in one.
    pub max_ranges_per_step: u64,
    /// What it keeps from one pass to the next.
    pub memory: &'a Memory,
}

impl<R: Rpc> Follower<'_, R> {
    /// Reads from the watermark to the final point, or to the first range it cannot read.
    pub async fn step(&self) -> Result<Step, sqlx::Error> {
        let head = match self.pair.final_point().await {
            Ok(h) => h,
            Err(e) => return Ok(Step::Unavailable(e.to_string())),
        };
        {
            // Issue #42: the vault's balances at the head, read before the head is recorded and
            // recorded with it, in one transaction, so a final point the reserve check picks has
            // its readings (REQ-BK-8, NFR-5). A head already read is not read again; a head the
            // payout prover recorded first, with no readings, is read now, or the check would
            // find no reading at the latest final point while a payout is in flight and pause
            // the asset (PR #50 review M4).
            let (readings, fee) = if store::head_read(self.pool, self.network, &head).await? {
                (Vec::new(), None)
            } else {
                (
                    reserve::readings(self.pair, &self.watch, head.number).await,
                    // Issue #14: the delivery account's fee position, read at the same point and
                    // recorded with it. A read that fails is an unknown reading, never an error.
                    Some(fee::read(self.pair, self.watch.delivery, head.number).await),
                )
            };
            let mut tx = self.pool.begin().await?;
            if let Head::Conflict(stored) = store::final_head(&mut tx, self.network, &head).await? {
                return Ok(Step::Unavailable(format!(
                    "REQ-OB-2: block {} is final at {} here, and {} is recorded",
                    head.number,
                    head.hash,
                    hex0x(&stored)
                )));
            }
            store::record_readings(&mut tx, self.network, &head, &readings).await?;
            if let Some(f) = &fee {
                // A fee position is not the head: if it cannot be written (a table not yet
                // migrated, a grant or a guard that drifted), a savepoint takes back only it, and
                // the head and the readings commit. Only a failure of the savepoint itself, the
                // connection, is the step's.
                let mut sp = sqlx::Acquire::begin(&mut *tx).await?;
                match store::record_fee_position(&mut sp, self.network, &head, f).await {
                    Ok(()) => sp.commit().await?,
                    Err(e) => {
                        sp.rollback().await?;
                        tracing::error!(
                            network = self.network,
                            block = head.number,
                            error = %e,
                            "REQ-ST-6: the delivery account's fee position could not be recorded; \
                             the head and the reserve readings are recorded without it, and \
                             fee_position_age_seconds grows until it can be"
                        );
                    }
                }
            }
            tx.commit().await?;
            if let Some(f) = fee.as_ref().filter(|f| f.amount.is_none()) {
                tracing::warn!(
                    network = self.network,
                    block = head.number,
                    reason = f.unknown_reason.as_deref().unwrap_or_default(),
                    "REQ-ST-6: the delivery account's fee position is unknown at this final head"
                );
            }
            for r in readings.iter().filter(|r| r.amount.is_none()) {
                tracing::warn!(
                    network = self.network,
                    block = head.number,
                    token = %r.subject,
                    reason = r.unknown_reason.as_deref().unwrap_or_default(),
                    "REQ-BK-8: a balance at the vault is unknown at this final head"
                );
            }
        }
        self.walk(&head).await
    }

    /// Reads from the watermark towards `head`, range by range, at the size [`Memory`] keeps. A
    /// range that fails for a reason a smaller one may not have ([`Failure::split`]) halves the
    /// size and ends the step ([`Step::Narrowed`]), so the loop beats the health check while a
    /// heavy range is narrowed and the next step goes on at the halved size; only a block that
    /// cannot be read alone, or a range a provider refused ([`Failure::refused`]), is a gap
    /// (GHSA-36gm-47hq-pfx7, final review H1). [`GROW_AFTER`] whole ranges (not one the head clips short) read in a row at one size
    /// double it, back up to `max_range`; any failure starts that count again (final review B).
    /// A range refused [`REFUSALS_BEFORE_HALVING`] times in a row from the same block is a gap
    /// still, and the next try reads it at half the size (final review C). So a range costs at
    /// most `halvings(max_range)` failed reads before it is read or is one block (7 at 100
    /// blocks), and a step records at most `max_ranges_per_step` ranges.
    async fn walk(&self, head: &Header) -> Result<Step, sqlx::Error> {
        let watermark = store::watermark(self.pool, self.network).await?;
        let mut next = watermark.map_or(self.start_block, |w| w + 1);
        if next > head.number {
            return Ok(Step::CaughtUp {
                watermark: watermark.unwrap_or(head.number),
            });
        }
        let full = self.max_range.max(1);
        let (first, mut recorded, mut ranges) = (next, 0, 0);
        let mut size = self.memory.size(full);
        while next <= head.number && ranges < self.max_ranges_per_step.max(1) {
            let last = head.number.min(next.saturating_add(size - 1));
            // A range the head clips short is no evidence that `size` reads (review rw-36gm, F3).
            let whole = last - next + 1 == size;
            match self.read_range(next, last).await {
                Ok(found) => {
                    recorded += self
                        .record_read(Ranges::Watermark, next, last, head, &found)
                        .await?;
                    next = last + 1;
                    ranges += 1;
                    self.memory.clear_refusals();
                    // Final review B: grown only after `GROW_AFTER` reads in a row at this size, so
                    // a size that just failed is not tried again after a single read.
                    if size < full && whole && self.memory.read_one() >= GROW_AFTER {
                        size = size.saturating_mul(2).min(full);
                        self.memory.set_size(size);
                    }
                }
                Err(Failure { reason, split, .. }) if split && last > next => {
                    size = (last - next).div_ceil(2);
                    self.memory.set_size(size);
                    self.memory.clear_refusals();
                    tracing::info!(
                        network = self.network,
                        first = next,
                        last,
                        size,
                        reason = %reason,
                        "REQ-OB-3: a range could not be read; reading it again in halves"
                    );
                    return Ok(Step::Narrowed {
                        at: next,
                        size,
                        reason,
                    });
                }
                Err(Failure {
                    reason, refused, ..
                }) => {
                    tracing::warn!(
                        network = self.network,
                        first = next,
                        last,
                        reason = %reason,
                        "REQ-OB-3: a range could not be read; recorded as a gap, to be filled before anything after it"
                    );
                    store::record_gap(self.pool, self.network, next, last, head, &reason).await?;
                    self.memory.break_streak();
                    if !refused {
                        self.memory.clear_refusals();
                    } else if self.memory.refused_at(next) >= REFUSALS_BEFORE_HALVING && last > next
                    {
                        // Final review C: no kind of failure holds the walk at one size for good. The
                        // range is still a gap now (the pass does not beat, and the next pass reads
                        // through another pair); the next try reads it at half the size.
                        let halved = (last - next).div_ceil(2);
                        self.memory.set_size(halved);
                        self.memory.clear_refusals();
                        tracing::info!(
                            network = self.network,
                            first = next,
                            last,
                            size = halved,
                            refusals = REFUSALS_BEFORE_HALVING,
                            "REQ-OB-3: a range was refused again and again; the next try reads it in halves"
                        );
                    }
                    return Ok(Step::Gap {
                        first: next,
                        last,
                        reason,
                    });
                }
            }
        }
        // The walk reached the head, or the step's bound: `next - 1` is the last block recorded.
        Ok(Step::Read {
            first,
            last: next - 1,
            observations: recorded,
        })
    }

    /// The other tokens' stream (module documentation, "Other tokens"): from where it stopped to
    /// the watermark, in ranges recorded in `other_token_ranges`, never in `observation_ranges`,
    /// under the latest final head the store holds. The loop calls it after the payouts and the
    /// proofs (review finding 3), only in a pass that reached the final point (final review A).
    ///
    /// No read starts once `bounds.budget` has passed; a read that started runs to its end or to
    /// `bounds.read_limit`, and is recorded either way: what it read, or a failed try of its range
    /// (final review M1). So nothing the stream tries goes unrecorded, and a stream that cannot
    /// read shows in `other_token_open_gaps` and `other_token_lag_blocks`.
    ///
    /// First, at most one open gap whose last try is an hour old is tried again
    /// ([`store::other_gap_to_retry`], at most [`GAP_SEARCH`] gaps looked at): a read of exactly
    /// its blocks fills it; a gap of more than one block that fails for a reason a smaller range
    /// may not have is split in two halves, each a gap of its own (final review L2); any other
    /// failure is one more try, and the try that spends `max_tries` gives it up, with a read
    /// anomaly (review finding 4). Then the stream reads on from its frontier: a range that fails
    /// that way is halved while the budget lasts, down to one block, and is a gap there, passed;
    /// when the budget or `halvings(max_range)` failed reads in a row are spent first, the range
    /// that failed last is the gap, passed, and the stream stops, so the next pass goes on after it.
    /// A failed connection is a gap at once and ends the stream for this pass. A pass reads at most
    /// `max_ranges_per_step` ranges.
    /// Nothing here fails the pass but the store.
    pub async fn step_other(&self, bounds: OtherBounds) -> Result<(), sqlx::Error> {
        let deadline = tokio::time::Instant::now() + bounds.budget;
        let max_tries = bounds.max_tries.max(1);
        let Some(head) = store::latest_final_head(self.pool, self.network).await? else {
            return Ok(());
        };
        let Some(top) = store::watermark(self.pool, self.network)
            .await?
            .map(|w| w.min(head.number))
        else {
            return Ok(());
        };
        if let Some(gap) = self.gap_to_retry().await? {
            self.retry_other_gap(gap, &head, bounds.read_limit, max_tries)
                .await?;
        }
        let mut next = store::other_frontier(self.pool, self.network)
            .await?
            .map_or(self.start_block, |w| w + 1);
        let full = self.max_range.max(1);
        let (mut size, mut ranges, mut failures) = (full, 0, 0);
        while next <= top
            && ranges < self.max_ranges_per_step.max(1)
            && tokio::time::Instant::now() < deadline
        {
            let last = top.min(next.saturating_add(size - 1));
            match self.read_other_bounded(next, last, bounds.read_limit).await {
                Ok(found) => {
                    self.record_other(next, last, &head, found).await?;
                    next = last + 1;
                    ranges += 1;
                    failures = 0;
                    size = size.saturating_mul(2).min(full);
                }
                Err(Failure { split, .. })
                    if split
                        && last > next
                        && failures < halvings(full)
                        && tokio::time::Instant::now() < deadline =>
                {
                    failures += 1;
                    size = (last - next).div_ceil(2);
                }
                Err(Failure { reason, split, .. }) => {
                    tracing::warn!(
                        network = self.network,
                        first = next,
                        last,
                        reason = %reason,
                        "REQ-IN-6: the other tokens' transfers to the vault could not be read; \
                         recorded as a gap of their own, tried again later; the watermark is not held"
                    );
                    store::record_other_gap(self.pool, self.network, next, last, &head, &reason)
                        .await?;
                    next = last + 1;
                    if !split || failures >= halvings(full) {
                        // No provider could be connected to, or this pass's halvings are spent: the
                        // rest of it would fail alike.
                        break;
                    }
                    failures += 1;
                }
            }
        }
        if tokio::time::Instant::now() >= deadline {
            tracing::debug!(
                network = self.network,
                budget_ms = bounds.budget.as_millis(),
                "REQ-IN-6: the other tokens' stream used its budget for this pass; it goes on next pass"
            );
        }
        Ok(())
    }

    /// The open gap to try again this pass, if any (final review L3): the search goes on after the
    /// gap it reached last time, looks at [`GAP_SEARCH`] gaps at most, and starts again from the
    /// lowest once it finds none after.
    async fn gap_to_retry(&self) -> Result<Option<store::OtherGap>, sqlx::Error> {
        let after = self.memory.gap_after();
        let search = store::other_gap_to_retry(self.pool, self.network, after, GAP_SEARCH).await?;
        match search {
            store::GapSearch::Found(gap) => {
                self.memory.set_gap_after(Some((gap.first, gap.last)));
                Ok(Some(gap))
            }
            store::GapSearch::NoneUpTo(reached) => {
                self.memory.set_gap_after(Some(reached));
                Ok(None)
            }
            store::GapSearch::NoneAfter if after.is_some() => {
                self.memory.set_gap_after(None);
                match store::other_gap_to_retry(self.pool, self.network, None, GAP_SEARCH).await? {
                    store::GapSearch::Found(gap) => {
                        self.memory.set_gap_after(Some((gap.first, gap.last)));
                        Ok(Some(gap))
                    }
                    store::GapSearch::NoneUpTo(reached) => {
                        self.memory.set_gap_after(Some(reached));
                        Ok(None)
                    }
                    store::GapSearch::NoneAfter => Ok(None),
                }
            }
            store::GapSearch::NoneAfter => Ok(None),
        }
    }

    /// Tries `gap` again: a read of exactly its blocks fills it; a failure a smaller range may not
    /// have splits a gap of more than one block in two; any other failure is one more try, and
    /// the try that spends `max_tries` gives it up.
    async fn retry_other_gap(
        &self,
        gap: store::OtherGap,
        head: &Header,
        read_limit: Duration,
        max_tries: u64,
    ) -> Result<(), sqlx::Error> {
        if gap.tries >= max_tries {
            // Its tries are spent (a bound lowered since): given up without another read.
            return store::abandon_other_gap(
                self.pool,
                self.network,
                gap,
                head,
                "the gap's tries were spent before this pass",
            )
            .await;
        }
        match self
            .read_other_bounded(gap.first, gap.last, read_limit)
            .await
        {
            Ok(found) => {
                self.record_other(gap.first, gap.last, head, found).await?;
            }
            Err(Failure { reason, split, .. }) if split && gap.last > gap.first => {
                tracing::info!(
                    network = self.network,
                    first = gap.first,
                    last = gap.last,
                    reason = %reason,
                    "REQ-IN-6: a gap of the other tokens' stream failed again; split in two halves"
                );
                store::split_other_gap(self.pool, self.network, gap, head, &reason).await?;
            }
            Err(Failure { reason, .. }) => {
                store::record_other_gap(
                    self.pool,
                    self.network,
                    gap.first,
                    gap.last,
                    head,
                    &reason,
                )
                .await?;
                let tried = store::OtherGap {
                    tries: gap.tries + 1,
                    ..gap
                };
                if tried.tries >= max_tries {
                    tracing::error!(
                        network = self.network,
                        first = gap.first,
                        last = gap.last,
                        tries = tried.tries,
                        reason = %reason,
                        "REQ-IN-6: a gap of the other tokens' stream is given up after its tries; a read anomaly is recorded for a person"
                    );
                    store::abandon_other_gap(self.pool, self.network, tried, head, &reason).await?;
                }
            }
        }
        Ok(())
    }

    /// [`Follower::read_other_range`], cut at `limit`: a read cut is a failure a smaller range may
    /// not have, recorded by the caller as a try of its range (final review M1).
    async fn read_other_bounded(
        &self,
        first: u64,
        last: u64,
        limit: Duration,
    ) -> Result<Vec<Observed>, Failure> {
        match tokio::time::timeout(limit, self.read_other_range(first, last)).await {
            Ok(read) => read,
            Err(_) => Err(Failure::narrow(format!(
                "the read of blocks {first} to {last} did not end within {} ms",
                limit.as_millis()
            ))),
        }
    }

    /// Records an other tokens' range, without the references a `Payout` already holds.
    async fn record_other(
        &self,
        first: u64,
        last: u64,
        head: &Header,
        mut found: Vec<Observed>,
    ) -> Result<usize, sqlx::Error> {
        let paired = store::paired_references(self.pool, self.network, first, last).await?;
        found.retain(|o| {
            !(matches!(o.event, "UnpairedReference" | "UndecodedReference")
                && paired.contains(&(o.log.block_hash.to_vec(), o.log.log_index)))
        });
        self.record_read(Ranges::OtherTokens, first, last, head, &found)
            .await
    }

    /// The logs `queries` answer in blocks `first` to `last` that `keep` keeps, by block and index.
    /// A removed log, or one outside the blocks asked for, fails the range.
    async fn fetch(
        &self,
        first: u64,
        last: u64,
        queries: &[LogQuery],
        keep: impl Fn(&Log) -> bool,
    ) -> Result<BTreeMap<(u64, u64), Log>, Failure> {
        let mut logs: BTreeMap<(u64, u64), Log> = BTreeMap::new();
        for q in queries {
            for l in self.pair.logs(q).await.map_err(Failure::of)? {
                if l.removed {
                    return Err(Failure::narrow(format!(
                        "REQ-OB-2: log {} of block {} is marked removed below the final point",
                        l.log_index, l.block_number
                    )));
                }
                if !(first..=last).contains(&l.block_number) {
                    return Err(Failure::narrow(format!(
                        "a log of block {} answers a query for blocks {first} to {last}",
                        l.block_number
                    )));
                }
                if keep(&l) {
                    logs.insert((l.block_number, l.log_index), l);
                }
            }
        }
        Ok(logs)
    }

    /// The vault's logs in blocks `first` to `last` that the watermark waits for, the same from
    /// both providers, each at the hash both give for its block, classified. Any failure is the
    /// range's gap reason.
    ///
    /// Only logs no stranger can multiply are asked for (GHSA-36gm-47hq-pfx7): the watched tokens'
    /// `Transfer`s to the vault ([`Watch::watched_tokens`]), the `Transfer`s from the vault of
    /// those and of every token ever admitted on the network (review finding 7), the directing
    /// contracts' `Directed`, the admitted tokens' `Upgraded`, and the emitter's `Reference`s **of
    /// the transactions in which the vault sent one of those tokens**, from those transactions'
    /// receipts. Anyone can call the emitter, so its other `Reference`s are read with the other
    /// tokens.
    pub async fn read_range(&self, first: u64, last: u64) -> Result<Vec<Observed>, Failure> {
        let w = &self.watch;
        let vault = w.vault.into_word();
        let watched = w.watched_tokens();
        // S1 (F-009 NOTES 13): the vault's outflows of a token no longer admitted keep a proof
        // unknown as an admitted one's do, so they are read for every token ever admitted.
        let mut outflow_tokens = watched.clone();
        for t in store::tokens_ever_admitted(self.pool, self.network)
            .await
            .map_err(|e| Failure::whole(format!("the store: {e}")))?
        {
            if let Ok(a) = t.parse::<Address>() {
                outflow_tokens.push(a);
            }
        }
        outflow_tokens.sort();
        outflow_tokens.dedup();
        let mut queries = Vec::new();
        if !watched.is_empty() {
            // Never with an empty address list, which asks for every contract's logs.
            queries.push(LogQuery {
                from: first,
                to: last,
                address: watched,
                topics: vec![Some(TRANSFER_TOPIC), None, Some(vault)],
            });
        }
        if !outflow_tokens.is_empty() {
            queries.push(LogQuery {
                from: first,
                to: last,
                address: outflow_tokens.clone(),
                topics: vec![Some(TRANSFER_TOPIC), Some(vault)],
            });
        }
        if !w.directing.is_empty() {
            // F-018: the directing contracts' `Directed` logs, and only when any is declared.
            queries.push(LogQuery {
                from: first,
                to: last,
                address: w.directing.iter().map(|(a, _)| *a).collect(),
                topics: vec![Some(DIRECTED_TOPIC)],
            });
        }
        if !w.declarations.tokens.is_empty() {
            // F-018: an admitted origin token's `Upgraded` (EIP-1967), which the core pages. A token
            // that is no proxy never emits it.
            queries.push(LogQuery {
                from: first,
                to: last,
                address: w.declarations.tokens.keys().copied().collect(),
                topics: vec![Some(UPGRADED_TOPIC)],
            });
        }
        let mut logs = self.fetch(first, last, &queries, |_| true).await?;
        // The transactions in which the vault sent value: a payout, an outflow, a conversion's
        // input. Their references pair a payout (`INV-14`) and keep a proof unknown (F-009
        // NOTES 13), so all of them are read, from each one's receipt.
        let sent: BTreeSet<(u64, u64, B256)> = logs
            .values()
            .filter_map(|l| {
                let (from, _, value) = (l.topics.first() == Some(&TRANSFER_TOPIC))
                    .then(|| evm::decode_transfer(&l.topics, &l.data))
                    .flatten()?;
                (from == w.vault && !value.is_zero()).then_some((
                    l.block_number,
                    l.tx_index,
                    l.tx_hash,
                ))
            })
            .collect();
        // Only the logs read from a receipt are compared between the providers (review finding
        // 6): the emitter's references and the vault's transfers out of those tokens. A provider
        // that differs on another log of the transaction (a network's fee log) holds nothing.
        let is_reference =
            |l: &Log| l.address == w.emitter && l.topics.first() == Some(&REFERENCE_TOPIC);
        let relied_on = |l: &Log| {
            is_reference(l)
                || (l.topics.first() == Some(&TRANSFER_TOPIC)
                    && l.topics.get(1) == Some(&vault)
                    && outflow_tokens.contains(&l.address))
        };
        for (n, index, hash) in sent {
            let Some(tx_logs) = self
                .pair
                .receipt_logs_where(hash, relied_on)
                .await
                .map_err(Failure::of)?
            else {
                return Err(Failure::narrow(format!(
                    "the receipt of {hash} is missing below the final point"
                )));
            };
            for l in tx_logs {
                if l.removed || l.block_number != n || l.tx_index != index || l.tx_hash != hash {
                    return Err(Failure::narrow(format!(
                        "the receipt of {hash} carries log {} of block {}, not of its \
                         transaction in block {n}",
                        l.log_index, l.block_number
                    )));
                }
                if is_reference(&l) {
                    logs.insert((l.block_number, l.log_index), l);
                }
            }
        }
        self.assemble(logs).await
    }

    /// The vault's logs in blocks `first` to `last` that the watermark does not wait for
    /// (module documentation, "Other tokens"): the `Transfer`s to the vault of any token but those
    /// of nothing, and the emitter's `Reference`s, checked and classified as
    /// [`Follower::read_range`]'s are. A watched token's are read too, for the declarations may
    /// have changed since the walk read the block; what the walk recorded is skipped at its
    /// coordinate (`INV-10`).
    pub async fn read_other_range(&self, first: u64, last: u64) -> Result<Vec<Observed>, Failure> {
        let w = &self.watch;
        let queries = [
            LogQuery {
                from: first,
                to: last,
                address: vec![],
                topics: vec![Some(TRANSFER_TOPIC), None, Some(w.vault.into_word())],
            },
            LogQuery {
                from: first,
                to: last,
                address: vec![w.emitter],
                topics: vec![Some(REFERENCE_TOPIC)],
            },
        ];
        let logs = self
            .fetch(first, last, &queries, |l| {
                if l.address == w.emitter && l.topics.first() == Some(&REFERENCE_TOPIC) {
                    return true;
                }
                // A transfer of nothing carries nothing. A watched token's are kept: the walk
                // recorded those it read, and `INV-10`'s coordinate dedupe skips them here, but a
                // token declared since the walk read its block (a restart) left that block's
                // transfer to this stream alone (review rw-36gm, F1: `REQ-IN-6`).
                !matches!(evm::decode_transfer(&l.topics, &l.data),
                          Some((_, _, value)) if value.is_zero())
            })
            .await?;
        self.assemble(logs).await
    }

    /// `logs`, each at the hash both providers give for its block, grouped by transaction and
    /// classified.
    async fn assemble(&self, logs: BTreeMap<(u64, u64), Log>) -> Result<Vec<Observed>, Failure> {
        // REQ-OB-2: each log's block still has the hash it reports, as both providers give it.
        let mut headers: BTreeMap<u64, Header> = BTreeMap::new();
        for &(n, _) in logs.keys() {
            if headers.contains_key(&n) {
                continue;
            }
            let h = match self.pair.header(n).await {
                Ok(Some(h)) => h,
                Ok(None) => {
                    return Err(Failure::narrow(format!(
                        "block {n} is missing below the final point"
                    )));
                }
                Err(e) => return Err(Failure::of(e)),
            };
            headers.insert(n, h);
        }
        let mut by_tx: BTreeMap<(u64, u64), Vec<Log>> = BTreeMap::new();
        for l in logs.into_values() {
            let h = &headers[&l.block_number];
            if l.block_hash != h.hash {
                return Err(Failure::narrow(format!(
                    "REQ-OB-2: log {} of block {} reports block hash {}, the final chain has {}",
                    l.log_index, l.block_number, l.block_hash, h.hash
                )));
            }
            by_tx
                .entry((l.block_number, l.tx_index))
                .or_default()
                .push(l);
        }
        let mut out = Vec::new();
        for ((n, _), tx_logs) in by_tx {
            if tx_logs.iter().any(|l| l.tx_hash != tx_logs[0].tx_hash) {
                return Err(Failure::narrow(format!(
                    "two transaction hashes at one transaction index of block {n}"
                )));
            }
            out.extend(self.watch.classify(&tx_logs, headers[&n].timestamp));
        }
        Ok(out)
    }

    /// Records blocks `first` to `last` as read under `head`, in `ranges`, with their
    /// observations, each final, in one transaction. An observation already recorded at its
    /// coordinate is not recorded again (`INV-10`). Returns how many were new.
    async fn record_read(
        &self,
        ranges: Ranges,
        first: u64,
        last: u64,
        head: &Header,
        observations: &[Observed],
    ) -> Result<usize, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let mut new = 0;
        for o in observations {
            let id: Option<i64> = sqlx::query_scalar(
                "INSERT INTO observations (network, block_number, block_hash, block_time, \
                   position_kind, position_index, token, amount, sender, recipient, \
                   on_chain_reference, executed, detail, kind) \
                 VALUES ($1, $2, $3, to_timestamp(0) + $4::bigint * interval '1 second', 'log', \
                   $5, $6, $7::numeric, $8, $9, $10, true, $11::text::jsonb, $12) \
                 ON CONFLICT ON CONSTRAINT observations_coordinate_once DO NOTHING RETURNING id",
            )
            .bind(self.network)
            .bind(i64_of(o.log.block_number)?)
            .bind(o.log.block_hash.as_slice())
            .bind(i64_of(o.time)?)
            .bind(i64_of(o.log.log_index)?)
            .bind(&o.token)
            .bind(&o.amount)
            .bind(&o.sender)
            .bind(&o.recipient)
            .bind(o.reference.map(|r| r.to_vec()))
            .bind(o.detail.to_string())
            .bind(kind(o.event))
            .fetch_optional(&mut *tx)
            .await?;
            if let Some(id) = id {
                new += 1;
                sqlx::query(
                    "INSERT INTO observation_outcomes (observation_id, outcome, \
                       final_block_number, final_block_hash) VALUES ($1, 'final', $2, $3)",
                )
                .bind(id)
                .bind(i64_of(head.number)?)
                .bind(head.hash.as_slice())
                .execute(&mut *tx)
                .await?;
            }
        }
        sqlx::query(&format!(
            "INSERT INTO {} (network, first_block, last_block, outcome, \
               final_block_number, final_block_hash) VALUES ($1, $2, $3, 'read', $4, $5)",
            ranges.table()
        ))
        .bind(self.network)
        .bind(i64_of(first)?)
        .bind(i64_of(last)?)
        .bind(i64_of(head.number)?)
        .bind(head.hash.as_slice())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(new)
    }
}

/// Where a range read is recorded.
#[derive(Clone, Copy, Debug)]
enum Ranges {
    /// `observation_ranges`: the watermark's.
    Watermark,
    /// `other_token_ranges` (migration 0152): the other tokens' stream, never the watermark's.
    OtherTokens,
}

impl Ranges {
    fn table(self) -> &'static str {
        match self {
            Self::Watermark => "observation_ranges",
            Self::OtherTokens => "other_token_ranges",
        }
    }
}

/// How many times a range of `size` blocks halves before one block is left, at most.
fn halvings(size: u64) -> u64 {
    u64::from(64 - size.max(1).saturating_sub(1).leading_zeros())
}
