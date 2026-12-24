// Copyright (c) 2026 Pagos Cube LLC
// SPDX-License-Identifier: GPL-3.0-or-later
//! `refused_deposits` (migration 0157; `REQ-RQ-7`, `REQ-GV-5`, `REQ-ST-8`): the operators' view of
//! the deposit requests that were refused, by the arrival each one named. The coordinate is the
//! requester's claim. The view shows nothing else of the request, and its reader reads no table.
//! What the ingress itself records is `services/ingress/tests/refused_deposits.rs`.

mod common;

use common::*;
use sqlx::PgPool;

/// Records, as the ingress would, a request of `kind` with `body`, answered with `error`.
async fn refused(pool: &PgPool, n: usize, kind: &str, body: &str, error: Option<&str>) {
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO intake (request_reference, requester, kind, body, body_digest) \
         VALUES ('req-' || $1, 'requester-a', $2, $3::jsonb, '\\x01') RETURNING id",
    )
    .bind(n.to_string())
    .bind(kind)
    .bind(body)
    .fetch_one(pool)
    .await
    .expect("intake");
    let transfer = match error {
        Some(_) => None,
        // An answer with no error names a transfer.
        None => Some(bound_deposit(pool, &format!("accepted-{n}"), 7000 + n as i64).await),
    };
    sqlx::query(
        "INSERT INTO intake_answers (intake_id, transfer_id, bridge_reference, error) \
         VALUES ($1, $2, 'bz-r-' || $3, $4::refusal_error)",
    )
    .bind(id)
    .bind(transfer)
    .bind(n.to_string())
    .bind(error)
    .execute(pool)
    .await
    .expect("answer");
}

/// A block hash as JSON text: `digits`, hexadecimal, after `0x`.
fn hex_text(digits: &str) -> String {
    format!(r#""0x{digits}""#)
}

/// A body claiming a coordinate, each part given as JSON text.
fn claim(network: &str, block_number: &str, block_hash: &str, position: &str) -> String {
    format!(
        r#"{{"coordinate":{{"network":{network},"block_number":{block_number},"block_hash":{block_hash},"position":{position}}}}}"#
    )
}

fn good() -> String {
    claim(
        r#""origin-a""#,
        "9223372036854775807",
        &hex_text(&"AbCd".repeat(16)),
        r#"{"kind":"transaction","index":4294967295}"#,
    )
}

/// Declares the network the good claims name: only a declared one is shown. Not for a test that
/// calls `bound_deposit`, which declares it itself.
async fn declare_network(pool: &PgPool) {
    exec(
        pool,
        "INSERT INTO networks (network, role, address_format) VALUES ('origin-a', 'origin', 'opaque')",
    )
    .await;
}

type Row = (
    Option<String>,
    Option<i64>,
    Option<Vec<u8>>,
    Option<String>,
    Option<i64>,
    Option<String>,
    String,
);

const ROWS: &str = "SELECT network, block_number, block_hash, position_kind::text, \
     position_index, amount::text, error FROM refused_deposits ORDER BY error, block_number";

fn unreadable() -> Vec<String> {
    // Each body has one fault; what stands for the other fields is readable.
    let hash32 = hex_text(&"ab".repeat(32));
    let (n, b, h) = (r#""origin-a""#, "12", hash32.as_str());
    let p = r#"{"kind":"log","index":0}"#;
    let mut bodies: Vec<String> = [
        "{}",
        "[1,2]",
        r#""text""#,
        "null",
        r#"{"coordinate":null}"#,
        r#"{"coordinate":"0xab"}"#,
        r#"{"coordinate":[1]}"#,
    ]
    .map(str::to_owned)
    .to_vec();
    for network in ["null", "7", r#""""#, r#"["a"]"#, r#""not declared""#] {
        bodies.push(claim(network, b, h, p));
    }
    for number in [
        "null",
        r#""12""#,
        "-1",
        "1.5",
        "9223372036854775808",
        "1e300",
    ] {
        bodies.push(claim(n, number, h, p));
    }
    // 31, 32 and a half, 33, 20 and 1 bytes; then 32 with no prefix, a letter that is no digit,
    // and a trailing line break.
    let wrong_length = [62, 65, 66, 40, 2].map(|digits| hex_text(&"a".repeat(digits)));
    let no_prefix = format!(r#""{}""#, "ab".repeat(32));
    let not_hex = hex_text(&"z".repeat(64));
    let line_break = hex_text(&format!(r"{}\n", "ab".repeat(32)));
    for hash in wrong_length.iter().map(String::as_str).chain([
        "null",
        "12",
        r#""0x""#,
        no_prefix.as_str(),
        not_hex.as_str(),
        line_break.as_str(),
    ]) {
        bodies.push(claim(n, b, hash, p));
    }
    for position in [
        "null",
        r#""log""#,
        r#"{"index":0}"#,
        r#"{"kind":"log"}"#,
        r#"{"kind":"event","index":0}"#,
        r#"{"kind":1,"index":0}"#,
        r#"{"kind":"log","index":"0"}"#,
        r#"{"kind":"log","index":-1}"#,
        r#"{"kind":"log","index":4294967296}"#,
        r#"{"kind":"log","index":1e40}"#,
    ] {
        bodies.push(claim(n, b, h, position));
    }
    bodies
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_rq_7_an_unreadable_body_has_an_empty_position_and_breaks_nothing(pool: PgPool) {
    declare_network(&pool).await;
    let bodies = unreadable();
    for (n, body) in bodies.iter().enumerate() {
        refused(&pool, n, "deposit", body, Some("ERR-SourceNotFound")).await;
    }
    refused(&pool, 1000, "deposit", &good(), Some("ERR-UnknownRoute")).await;

    let rows: Vec<Row> = sqlx::query_as(ROWS).fetch_all(&pool).await.expect("read");
    assert_eq!(rows.len(), bodies.len() + 1);
    let empty: Row = (
        None,
        None,
        None,
        None,
        None,
        None,
        "ERR-SourceNotFound".into(),
    );
    for (n, row) in rows[..bodies.len()].iter().enumerate() {
        assert_eq!(row, &empty, "row {n}");
    }
    assert_eq!(
        rows.last().unwrap(),
        &(
            Some("origin-a".into()),
            Some(i64::MAX),
            Some([0xab, 0xcd].repeat(16)),
            Some("transaction".into()),
            Some(4_294_967_295),
            None,
            "ERR-UnknownRoute".into(),
        )
    );
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_rq_7_a_block_hash_of_32_bytes_is_shown(pool: PgPool) {
    declare_network(&pool).await;
    let hash = format!(r#""0x{}""#, "ef".repeat(32));
    let body = claim(r#""origin-a""#, "12", &hash, r#"{"kind":"log","index":0}"#);
    refused(&pool, 1, "deposit", &body, Some("ERR-SourceNotFound")).await;
    let shown: Option<Vec<u8>> = sqlx::query_scalar("SELECT block_hash FROM refused_deposits")
        .fetch_one(&pool)
        .await
        .expect("read");
    assert_eq!(shown, Some(vec![0xef; 32]));
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_st_8_an_address_of_another_form_than_a_block_hash_is_never_shown(pool: PgPool) {
    // Made up, of the two forms a destination takes; a 32-byte account in hexadecimal would pass as
    // a block hash, which the view's comment says.
    const HEX: &str = "1111222233334444555566667777888899990000";
    const SS58: &str = "5MadeUpAddressForTestsOnlyNoSuchAccountAnywhere1";
    declare_network(&pool).await;
    let hash32 = hex_text(&"ab".repeat(32));
    let position = r#"{"kind":"log","index":0}"#;
    let (hex, ss58) = (hex_text(HEX), format!(r#""{SS58}""#));
    let cases = [
        (r#""origin-a""#, hex.as_str()),
        (r#""origin-a""#, ss58.as_str()),
        (hex.as_str(), hash32.as_str()),
        (ss58.as_str(), hash32.as_str()),
    ];
    for (n, (network, hash)) in cases.iter().enumerate() {
        let body = claim(network, "12", hash, position);
        refused(&pool, n, "deposit", &body, Some("ERR-SourceNotFound")).await;
    }
    let shown: Vec<String> = sqlx::query_scalar("SELECT r::text FROM refused_deposits r")
        .fetch_all(&pool)
        .await
        .expect("read");
    assert_eq!(shown.len(), cases.len());
    for row in &shown {
        assert!(
            !row.to_lowercase().contains(HEX) && !row.contains(SS58),
            "the view shows an address: {row}"
        );
    }
    let rows: Vec<Row> = sqlx::query_as(ROWS).fetch_all(&pool).await.expect("read");
    for row in rows {
        let position = (row.0, row.1, row.2, row.3, row.4);
        assert_eq!(position, (None, None, None, None, None));
    }
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_rq_7_only_refused_deposit_requests_are_listed(pool: PgPool) {
    // Declares what `bound_deposit` needs, for the accepted answer.
    bound_deposit(&pool, "seed", 100).await;
    refused(&pool, 1, "deposit", &good(), Some("ERR-RoutePaused")).await;
    refused(&pool, 2, "deposit", &good(), None).await;
    refused(&pool, 3, "refund", &good(), Some("ERR-SourceNotFound")).await;
    refused(&pool, 4, "withdrawal", &good(), Some("ERR-SourceNotFound")).await;
    let errors: Vec<String> = sqlx::query_scalar("SELECT error FROM refused_deposits")
        .fetch_all(&pool)
        .await
        .expect("read");
    assert_eq!(errors, ["ERR-RoutePaused"]);
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_st_8_the_view_has_these_columns_and_no_other(pool: PgPool) {
    let columns: Vec<String> = sqlx::query_scalar(
        "SELECT column_name::text FROM information_schema.columns \
         WHERE table_schema = 'public' AND table_name = 'refused_deposits' \
         ORDER BY ordinal_position",
    )
    .fetch_all(&pool)
    .await
    .expect("columns");
    assert_eq!(
        columns,
        [
            "network",
            "block_number",
            "block_hash",
            "position_kind",
            "position_index",
            "amount",
            "error",
            "refused_at",
        ]
    );
    let barrier: bool = sqlx::query_scalar(
        "SELECT 'security_barrier=true' = ANY (reloptions) FROM pg_class \
         WHERE oid = 'refused_deposits'::regclass",
    )
    .fetch_one(&pool)
    .await
    .expect("options");
    assert!(barrier);
}

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_gv_5_the_operator_reads_the_view_and_neither_table(pool: PgPool) {
    declare_network(&pool).await;
    refused(&pool, 1, "deposit", &good(), Some("ERR-RoutePaused")).await;
    let operator = operator_login(&pool, OPERATORS[0]).await;
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM refused_deposits")
        .fetch_one(&operator)
        .await
        .expect("the operator reads the view");
    assert_eq!(n, 1);
    for table in ["intake", "intake_answers"] {
        let error = sqlx::query(&format!("SELECT 1 FROM {table}"))
            .execute(&operator)
            .await
            .expect_err(table);
        assert_eq!(
            error.as_database_error().and_then(|e| e.code()).as_deref(),
            Some("42501"),
            "{table}: {error}"
        );
    }
}
