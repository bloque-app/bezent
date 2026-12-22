// Copyright (c) 2026 Pagos Cube LLC
// SPDX-License-Identifier: GPL-3.0-or-later
//! T-002-04: the route table, its limits, and backpressure (`REQ-LM-1`, `REQ-LM-2`, `REQ-LM-4`,
//! §8.4; `AC-G1.1`, `AC-G1.2`, `AC-G1.3`).

mod common;

use axum::http::{StatusCode, header};
use common::*;
use serde_json::Value;
use sqlx::PgPool;

fn assert_refused(body: &Value, error: &str) {
    assert_eq!(body["state"], "Refused", "{body}");
    assert_eq!(body["error"], error, "{body}");
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ac_g1_1_the_route_table_declares_limits_and_current_capacity(pool: PgPool) {
    let ingress = Ingress::new(&pool).await;
    ingress
        .post(
            "/v0/deposits",
            ALPHA,
            &deposit_body("ref-1", arrival(&pool, 1, 4_000).await),
        )
        .await;

    let (status, table) = ingress.get("/v0/routes", BETA).await;
    assert_eq!(status, StatusCode::OK);
    let routes = table["routes"].as_array().unwrap();
    assert_eq!(
        routes.len(),
        1,
        "a route not declared does not exist (REQ-AS-5)"
    );
    let r = &routes[0];
    assert_eq!(r["asset"], ASSET);
    assert_eq!(r["network"], ORIGIN);
    assert_eq!(r["direction"], "deposit");
    assert_eq!(r["minimum"], MINIMUM.to_string());
    assert_eq!(r["maximum"], MAXIMUM.to_string());
    assert_eq!(r["window"]["limit"], WINDOW_LIMIT.to_string());
    assert_eq!(r["window"]["seconds"], 86_400);
    assert_eq!(r["window"]["used"], "4000");
    assert_eq!(r["window"]["remaining"], (WINDOW_LIMIT - 4_000).to_string());
    assert_eq!(r["capacity"]["declared"], CAPACITY);
    assert_eq!(r["capacity"]["in_flight"], 1);
    assert_eq!(r["capacity"]["available"], CAPACITY - 1);
    assert_eq!(r["cutoffs"], serde_json::json!([]));
    assert_eq!(r["completion_budget_seconds"], 3_600);
    assert_eq!(r["paused"], false);
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ac_g1_2_a_request_outside_the_limits_is_refused_with_a_named_error(pool: PgPool) {
    let ingress = Ingress::new(&pool).await;

    let (_, answer) = ingress
        .post(
            "/v0/deposits",
            ALPHA,
            &deposit_body("below", arrival(&pool, 1, MINIMUM - 1).await),
        )
        .await;
    assert_refused(&answer, "ERR-BelowMinimum");

    let (_, answer) = ingress
        .post(
            "/v0/deposits",
            ALPHA,
            &deposit_body("above", arrival(&pool, 2, MAXIMUM + 1).await),
        )
        .await;
    assert_refused(&answer, "ERR-AboveMaximum");

    // The window: two at the maximum fit, a third would exceed it.
    for (block, reference) in [(3, "w-1"), (4, "w-2")] {
        let (_, answer) = ingress
            .post(
                "/v0/deposits",
                ALPHA,
                &deposit_body(reference, arrival(&pool, block, MAXIMUM).await),
            )
            .await;
        assert_eq!(answer["state"], "Accepted", "{answer}");
    }
    let (_, answer) = ingress
        .post(
            "/v0/deposits",
            ALPHA,
            &deposit_body("w-3", arrival(&pool, 5, MAXIMUM).await),
        )
        .await;
    assert_refused(&answer, "ERR-WindowExceeded");

    // A token admitted for an asset with no route.
    let routeless = observe(
        &pool,
        6,
        ROUTELESS_TOKEN,
        1_000,
        "0x00000000000000000000000000000000000000bb",
    )
    .await;
    let (_, answer) = ingress
        .post("/v0/deposits", ALPHA, &deposit_body("no-route", routeless))
        .await;
    assert_refused(&answer, "ERR-UnknownRoute");

    // A pause of the asset (REQ-GV-1).
    exec(
        &pool,
        &format!("INSERT INTO pauses (asset) VALUES ('{ASSET}')"),
    )
    .await;
    let (_, answer) = ingress
        .post(
            "/v0/deposits",
            ALPHA,
            &deposit_body("paused", arrival(&pool, 7, 1_000).await),
        )
        .await;
    assert_refused(&answer, "ERR-RoutePaused");
    let (_, table) = ingress.get("/v0/routes", ALPHA).await;
    assert_eq!(table["routes"][0]["paused"], true);

    // Each refusal moved nothing: no refused transfer binds its arrival (INV-2), and each one's
    // arrival can still be bound once the condition clears.
    let bound_refused: i64 = scalar(
        &pool,
        "SELECT count(*) FROM transfers WHERE state = 'Refused' AND source_network IS NOT NULL",
    )
    .await;
    assert_eq!(bound_refused, 0);
    exec(&pool, "DELETE FROM pauses").await;
    let (_, answer) = ingress
        .post(
            "/v0/deposits",
            ALPHA,
            &deposit_body("unpaused", coordinate(7)),
        )
        .await;
    assert_eq!(answer["state"], "Accepted", "{answer}");
}

/// `AC-I1.2`, `REQ-IC-2`, issue #77: a compromise alert refuses new requests at once, whichever
/// role raised it. The route table says so. No other service is involved.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ac_i1_2_a_compromise_alert_refuses_new_requests(pool: PgPool) {
    let ingress = Ingress::new(&pool).await;
    let signer = role_pool(&pool, bezent_store::SIGNER_ROLE).await;
    exec(
        &signer,
        "INSERT INTO event_log (kind, payload) VALUES ('key-compromise', '{\"dedupe\": \"seen\"}')",
    )
    .await;
    let (_, answer) = ingress
        .post(
            "/v0/deposits",
            ALPHA,
            &deposit_body("after-the-alert", arrival(&pool, 1, 4_000).await),
        )
        .await;
    assert_refused(&answer, "ERR-RoutePaused");
    let (_, table) = ingress.get("/v0/routes", ALPHA).await;
    assert_eq!(table["routes"][0]["paused"], true);
}

/// `AC-E2.3`, amendment 0028: while the reserve check cannot see an asset, the core's hold refuses
/// new requests for its routes exactly as a pause does, and the route table says the route is
/// paused; once the core lifts its hold (an evaluation holds), the same request is taken in. The
/// hold and its lift are written here by the core's own role.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ac_e2_3_a_blind_hold_refuses_new_requests_and_its_lift_admits_them(pool: PgPool) {
    let ingress = Ingress::new(&pool).await;
    let core = role_pool(&pool, bezent_store::CORE_ROLE).await;
    exec(
        &core,
        &format!(
            "WITH v AS (INSERT INTO reserve_evaluations (asset, evaluated_at, outcome, reason) \
                        VALUES ('{ASSET}', now(), 'incomplete', 'blind: catching up') RETURNING id) \
             INSERT INTO pauses (asset, cause, evaluation_id, held_heads) SELECT '{ASSET}', 'blind', id, '{{}}' FROM v"
        ),
    )
    .await;
    let body = deposit_body("while-blind", arrival(&pool, 1, 4_000).await);
    let (_, answer) = ingress.post("/v0/deposits", ALPHA, &body).await;
    assert_refused(&answer, "ERR-RoutePaused");
    let (_, table) = ingress.get("/v0/routes", ALPHA).await;
    assert_eq!(table["routes"][0]["paused"], true);
    // The check sees again: an evaluation holds, and the core lifts its hold.
    exec(
        &core,
        &format!(
            "INSERT INTO reserve_evaluations (asset, evaluated_at, outcome, book_entry_cut) \
             VALUES ('{ASSET}', now(), 'holds', 0); \
             DELETE FROM pauses WHERE asset = '{ASSET}' AND cause = 'blind'"
        ),
    )
    .await;
    let (_, answer) = ingress
        .post(
            "/v0/deposits",
            ALPHA,
            &deposit_body("once-seen", coordinate(1)),
        )
        .await;
    assert_eq!(answer["state"], "Accepted", "{answer}");
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ac_g1_3_when_bezent_cannot_keep_up_new_requests_are_refused_with_overloaded(pool: PgPool) {
    let ingress = Ingress::new(&pool).await;
    let body = deposit_body("ref-1", arrival(&pool, 1, 1_000).await);

    // Every intake permit is taken: the request is refused, retryably, and nothing is recorded.
    let permits = ingress.app.intake_permits();
    let held = permits
        .clone()
        .acquire_many_owned(u32::try_from(permits.available_permits()).unwrap())
        .await
        .unwrap();
    let (status, answer) = ingress
        .call("POST", "/v0/deposits", Some(ALPHA), Some(&body))
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(answer["error"], "ERR-Overloaded");
    assert_eq!(count(&pool, "intake").await, 0);
    drop(held);

    // Retried with the same reference, it is taken in.
    let (status, answer) = ingress.post("/v0/deposits", ALPHA, &body).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(answer["state"], "Accepted");
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ac_g1_3_a_route_at_capacity_refuses_with_overloaded_and_records_nothing(pool: PgPool) {
    let ingress = Ingress::new(&pool).await;
    exec(&pool, "UPDATE routes SET capacity = 1").await;
    let (_, first) = ingress
        .post(
            "/v0/deposits",
            ALPHA,
            &deposit_body("ref-1", arrival(&pool, 1, 1_000).await),
        )
        .await;
    assert_eq!(first["state"], "Accepted");

    let second = deposit_body("ref-2", arrival(&pool, 2, 1_000).await);
    let request = axum::http::Request::builder()
        .method("POST")
        .uri("/v0/deposits")
        .header(header::AUTHORIZATION, format!("Bearer {ALPHA}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(serde_json::to_vec(&second).unwrap()))
        .unwrap();
    let response = {
        use tower::ServiceExt;
        bezent_ingress::router(ingress.app.clone())
            .oneshot(request)
            .await
            .unwrap()
    };
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.headers()[header::RETRY_AFTER], "1");
    let (_, table) = ingress.get("/v0/routes", ALPHA).await;
    assert_eq!(table["routes"][0]["capacity"]["available"], 0);
    assert_eq!(count(&pool, "intake").await, 1);

    // The first transfer ends (its observation withdrawn): capacity returns, and the same
    // request is taken in.
    exec(
        &pool,
        "INSERT INTO transitions (transfer_id, from_state, to_state, network, block_number, \
             block_hash, block_time) \
         SELECT id, 'Accepted', 'Withdrawn', 'origin-a', 5, '\\x05', '2026-10-13T00:00:00Z' \
         FROM transfers",
    )
    .await;
    let (status, answer) = ingress.post("/v0/deposits", ALPHA, &second).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(answer["state"], "Accepted");
}

/// Issue #166: the permit is taken before the credential is looked up, so a caller that cannot be
/// authenticated is bounded by the same in-flight limit as any request: with every permit held, an
/// unknown credential is refused `ERR-Overloaded` without a store query, and it is `401` once a
/// permit is free.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn issue_166_the_permit_is_taken_before_the_credential_is_looked_up(pool: PgPool) {
    let ingress = Ingress::new(&pool).await;
    let permits = ingress.app.intake_permits();
    let whole = permits.available_permits();
    let held = permits
        .clone()
        .acquire_many_owned(u32::try_from(whole).unwrap())
        .await
        .unwrap();
    // Closing the store's pool would turn a lookup into a 500: the refusal comes before it.
    let (status, answer) = ingress
        .call(
            "GET",
            "/v0/routes",
            Some("nobody-k1.not-a-secret-0123456789"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(answer["error"], "ERR-Overloaded");
    drop(held);

    let (status, _) = ingress
        .call(
            "GET",
            "/v0/routes",
            Some("nobody-k1.not-a-secret-0123456789"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // The permit of a finished request is back: a valid one is served, and the bound is whole.
    let (status, _) = ingress.call("GET", "/v0/routes", Some(ALPHA), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(permits.available_permits(), whole);
}
