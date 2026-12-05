// Copyright (c) 2026 Pagos Cube LLC
// SPDX-License-Identifier: GPL-3.0-or-later
//! One pass of the endpoint's loop, through one pair (amendment 0032), in this order:
//!
//! 1. the follower's steps, from the watermark to the final point (or a gap);
//! 2. the payouts: orders prepared, intents signed and sent, sent transactions sent again;
//! 3. the proofs ([`crate::proof::Prover::step`]);
//! 4. **then** the other tokens' stream ([`Follower::step_other`]), under a wall-clock budget.
//!
//! The other tokens' stream reads logs anyone can multiply, so its cost is an attacker's to choose
//! (GHSA-36gm-47hq-pfx7, review finding 3). It runs last, and for at most its budget, so payouts and
//! proofs always run first in every pass and a pass is never longer than its budget for it.

use std::time::Duration;

use crate::observe::{Follower, Step};
use crate::proof::Prover;
use crate::rpc::Rpc;
use crate::submit::Submitter;

/// What a pass found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ran {
    /// The follower reached the final point.
    pub caught_up: bool,
    /// The follower stopped on a gap or no final point: a provider of the pair failed or the two
    /// disagreed (`DEC-12`), and the next pass should read through another pair.
    pub provider_failed: bool,
}

/// The other tokens' stream's bounds for one pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OtherBounds {
    /// The most wall-clock time it runs.
    pub budget: Duration,
    /// How many tries a gap gets before it is given up.
    pub max_tries: u64,
}

/// Runs one pass (module documentation). `beat` is called whenever the pass made progress the
/// health check counts: a range read, and, once at the final point, each order prepared, each
/// intent signed and the end of the pass (issue #61). Only the store's failure fails the pass.
pub async fn run<R: Rpc>(
    follower: &Follower<'_, R>,
    submitter: &Submitter<'_, R>,
    prover: &Prover<'_, R>,
    other: OtherBounds,
    beat: impl Fn(),
) -> Result<Ran, sqlx::Error> {
    let mut provider_failed = false;
    let caught_up = loop {
        match follower.step().await? {
            // A walk that moves is healthy (issue #61): blocks were read and recorded.
            Step::Read { .. } => beat(),
            Step::CaughtUp { .. } => break true,
            other => {
                tracing::warn!(?other, "the follower stopped");
                // A gap or no final point: a provider of this pair failed or the two disagreed
                // (`DEC-12`); the next pass reads through another pair.
                provider_failed = true;
                break false;
            }
        }
    };
    for id in submitter.orders_to_prepare().await? {
        let outcome = submitter.prepare(id).await?;
        tracing::info!(order = id, ?outcome, "prepared");
        // Work done at the head is progress too, and a pass can take long (issue #61).
        if caught_up {
            beat();
        }
    }
    for id in submitter.intents_to_sign().await? {
        let outcome = submitter.sign_and_submit(id).await?;
        tracing::info!(intent = id, ?outcome, "signed");
        if caught_up {
            beat();
        }
    }
    submitter.resend().await?;
    prover.step().await?;
    // GHSA-36gm-47hq-pfx7 (review finding 3): last, and bounded.
    follower.step_other(other.budget, other.max_tries).await?;
    Ok(Ran {
        caught_up,
        provider_failed,
    })
}
