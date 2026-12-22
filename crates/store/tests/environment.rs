// Copyright (c) 2026 Pagos Cube LLC
// SPDX-License-Identifier: GPL-3.0-or-later
//! `REQ-KY-6`: which stores count as test ones, read from the `networks` table (`bezent_store::environment`).
//! A database test, so it lives here with the others: the unit tests of `--lib` run without a
//! database (the `database TLS` job runs them that way).

use bezent_store::environment;
use sqlx::PgPool;

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_ky_6_a_test_named_row_off_its_pin_counts_as_production(pool: PgPool) {
    sqlx::query(
        "INSERT INTO networks (network, role, address_format, backend) \
         VALUES ('kreivo-test', 'issuing', 'ss58', NULL), ('polygon-test', 'origin', 'evm', 'evm:80002')",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        environment::production_networks(&pool)
            .await
            .unwrap()
            .is_empty()
    );
    // Another chain's backend under a test name, and no backend at all.
    for (backend, shown) in [("'evm:137'", "evm:137"), ("NULL", "NULL")] {
        sqlx::query(&format!(
            "UPDATE networks SET backend = {backend} WHERE network = 'polygon-test'"
        ))
        .execute(&pool)
        .await
        .unwrap();
        let found = environment::production_networks(&pool).await.unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].contains(shown) && found[0].starts_with("polygon-test"),
            "{found:?}"
        );
    }
}

/// The signer runs this check at start-up with its own login, which acts as `bezent_signer`
/// (REQ-AR-3): its role must be able to read what the check reads (migrations 0055 and 0154). The
/// v0.5.3 signer stopped in production with "permission denied for table networks" because the
/// check read `backend` and the role held `network` alone.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn req_ky_6_the_signer_role_runs_the_start_up_check(pool: PgPool) {
    let options = (*pool.connect_options()).clone();
    let signer = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .after_connect(|conn, _| {
            Box::pin(async move {
                // role-switch-ok: a pool of its own that acts as the signer role for its whole life.
                sqlx::query("SET ROLE bezent_signer")
                    .execute(conn)
                    .await
                    .map(|_| ())
            })
        })
        .connect_with(options)
        .await
        .unwrap();
    environment::production_networks(&signer)
        .await
        .expect("the signer's role runs its start-up environment check");
}
