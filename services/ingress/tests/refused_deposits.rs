// Copyright (c) 2026 Pagos Cube LLC
// SPDX-License-Identifier: GPL-3.0-or-later
//! `refused_deposits` (migration 0157; `REQ-RQ-3`, `REQ-RQ-7`, `INV-2`) over what the ingress
//! itself records: a refused deposit request is found by the arrival it named, read as the
//! operators' role. That the request was refused says nothing of the arrival.

mod common;

use axum::http::StatusCode;
use common::*;
use serde_json::{Value, json};
use sqlx::PgPool;

/// A 32-byte block hash, as the view asks of a claim; the shared helpers' is shorter.
fn hash32(block: i64) -> Vec<u8> {
    let mut h = vec![0xab; 24];
    h.extend_from_slice(&block.to_be_bytes());
    h
}

/// The coordinate of (`ORIGIN`, `block`, log 0) with that hash.
fn claimed(block: i64) -> Value {
    let mut at = coordinate(block);
    at["block_hash"] = json!(format!("0x{}", hex::encode(hash32(block))));
    at
}

/// Records, as an endpoint would, a final arrival of `amount` at the reserve there.
async fn arrived(pool: &PgPool, block: i64, amount: i64) -> Value {
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO observations (network, block_number, block_hash, block_time, position_kind, \
             position_index, token, amount, sender, recipient, executed, kind) \
         VALUES ($1, $2, $3, '2026-10-13T00:00:00Z', 'log', 0, $4, $5, '0xfunder', $6, TRUE, \
             'arrival') RETURNING id",
    )
    .bind(ORIGIN)
    .bind(block)
    .bind(hash32(block))
    .bind(TOKEN)
    .bind(amount)
    .bind(RESERVE)
    .fetch_one(pool)
    .await
    .expect("observe");
    sqlx::query(
        "INSERT INTO observation_outcomes (observation_id, outcome, final_block_number, \
             final_block_hash) VALUES ($1, 'final', $2, '\\x01')",
    )
    .bind(id)
    .bind(block + 10)
    .execute(pool)
    .await
    .expect("outcome");
    claimed(block)
}

/// (amount, error) of the refusals naming `ORIGIN`, `block`, log 0, as an operator reads them.
async fn refusals(operator: &PgPool, block: i64) -> Vec<(Option<String>, String)> {
    sqlx::query_as(
        "SELECT amount::text, error FROM refused_deposits \
         WHERE network = $1 AND block_number = $2 AND block_hash = $3 \
           AND position_kind = 'log' AND position_index = 0 ORDER BY refused_at",
    )
    .bind(ORIGIN)
    .bind(block)
    .bind(hash32(block))
    .fetch_all(operator)
    .await
    .expect("read refused_deposits")
}

/// A deposit request whose destination is not on the issuing network.
fn misdirected(reference: &str, coordinate: Value) -> Value {
    let mut body = deposit_body(reference, coordinate);
    body["destination"] = json!({ "network": ORIGIN, "address": ORIGIN_ADDRESS });
    body
}

async fn ask(ingress: &Ingress, path: &str, body: &Value) -> (String, String) {
    let (status, answer) = ingress.post(path, ALPHA, body).await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
    (
        answer["state"].as_str().unwrap_or_default().to_owned(),
        answer["error"].as_str().unwrap_or_default().to_owned(),
    )
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn inv_2_every_refusal_of_an_arrival_is_found_and_it_can_still_be_accepted(pool: PgPool) {
    let ingress = Ingress::new(&pool).await;
    let operator = role_pool(&pool, bezent_store::OPERATOR_ROLE).await;
    let at = arrived(&pool, 10, 500).await;

    for reference in ["first", "second"] {
        let answer = ask(
            &ingress,
            "/v0/deposits",
            &misdirected(reference, at.clone()),
        )
        .await;
        assert_eq!(answer, ("Refused".into(), "ERR-InvalidDestination".into()));
    }
    let answer = ask(&ingress, "/v0/deposits", &deposit_body("third", at)).await;
    assert_eq!(answer, ("Accepted".into(), String::new()));

    let refused = (Some("500".into()), "ERR-InvalidDestination".into());
    assert_eq!(refusals(&operator, 10).await, [refused.clone(), refused]);
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_rq_3_a_request_refused_before_any_transfer_is_found_without_an_amount(pool: PgPool) {
    let ingress = Ingress::new(&pool).await;
    let operator = role_pool(&pool, bezent_store::OPERATOR_ROLE).await;
    let answer = ask(
        &ingress,
        "/v0/deposits",
        &deposit_body("unseen", claimed(11)),
    )
    .await;
    assert_eq!(answer.1, "ERR-SourceNotFound");
    assert_eq!(count(&pool, "transfers").await, 0);
    assert_eq!(
        refusals(&operator, 11).await,
        [(None, "ERR-SourceNotFound".into())]
    );
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_cv_2_a_refused_conversion_request_is_found_by_the_output_it_named(pool: PgPool) {
    let ingress = Ingress::new(&pool).await;
    let operator = role_pool(&pool, bezent_store::OPERATOR_ROLE).await;
    let body = json!({
        "request_reference": "conversion",
        "deposit_reference": "no-such-deposit",
        "conversion_output": claimed(12),
    });
    let answer = ask(&ingress, "/v0/deposits/conversion", &body).await;
    assert_eq!(answer.1, "ERR-SourceNotFound");
    assert_eq!(
        refusals(&operator, 12).await,
        [(None, "ERR-SourceNotFound".into())]
    );
}
