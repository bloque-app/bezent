// Copyright (c) 2026 Pagos Cube LLC
// SPDX-License-Identifier: GPL-3.0-or-later
//! Whether a store is a test one, from the networks it declares (`REQ-KY-6`: a test key never
//! meets a production network; PR #50 re-check M-1).
//!
//! A configuration line alone never makes a deployment a test one: a store is a test store only
//! when every network it declares is one of [`TEST_NETWORKS`]. The sidecar (which serves two of
//! them) and the core (which allows its test-only settings only on a test store) both read the
//! store through [`networks_outside`], so there is one rule.

use sqlx::PgPool;

/// The test networks: the public test networks bezent's test deployments run on, and the ids the
/// test harness declares. Never the id of a production network: the anvil forks of the harness
/// stand for production networks under their production ids, so they are not here.
pub const TEST_NETWORKS: &[&str] = &[
    // The sidecar's issuing and origin test networks (services/signer/fixtures).
    "kreivo-local",
    "polygon-amoy",
    // The public test networks of the other origin networks.
    "base-sepolia",
    "bnb-testnet",
    // The ids the services' tests and the zombienet harness declare.
    "kreivo-test",
    "polygon-test",
    "base-test",
];

/// Whether `network` is a test network.
pub fn is_test_network(network: &str) -> bool {
    TEST_NETWORKS.contains(&network)
}

/// The chain id each EVM test network is pinned to: a test name never stands for another chain,
/// whatever a configuration declares for it. The harness names (`polygon-test`, `base-test`) run on
/// the public test networks' ids.
pub const EVM_TEST_CHAIN_IDS: &[(&str, u64)] = &[
    ("polygon-amoy", 80002),
    ("polygon-test", 80002),
    ("base-sepolia", 84532),
    ("base-test", 84532),
    ("bnb-testnet", 97),
];

/// The genesis hashes of the production Substrate networks a test network never carries. A test
/// Kreivo network (`kreivo-local`, `kreivo-test`) is a local or harness chain whose genesis the run
/// produces, so it cannot be pinned to one value; it is pinned away from the production one
/// (`services/kreivo-endpoint/fixtures`).
pub const PRODUCTION_GENESIS: &[[u8; 32]] = &[[
    0xc7, 0x10, 0xa5, 0xf1, 0x6a, 0xdc, 0x17, 0xbc, 0xd2, 0x12, 0xcf, 0xf0, 0xae, 0xdc, 0xbf, 0x1c,
    0x12, 0x12, 0xa0, 0x43, 0xcd, 0xc0, 0xfb, 0x2d, 0xcb, 0xa8, 0x61, 0xef, 0xe5, 0x30, 0x5b, 0x01,
]];

/// Whether a declaration of a test network matches its pin: an EVM test network declares exactly its
/// pinned chain id, and a Substrate one declares a genesis that is not a production one. A network that is not a test
/// one has nothing to match here. Returns the reason when it does not.
pub fn confirm_pin(
    network: &str,
    chain_id: Option<u64>,
    genesis: Option<&[u8; 32]>,
) -> Result<(), String> {
    if !is_test_network(network) {
        return Ok(());
    }
    if let Some(&(_, pinned)) = EVM_TEST_CHAIN_IDS.iter().find(|(n, _)| *n == network) {
        if chain_id != Some(pinned) {
            return Err(format!(
                "test network {network} is pinned to chain id {pinned}, not {}",
                chain_id.map_or_else(|| "none".to_owned(), |c| c.to_string())
            ));
        }
    } else if chain_id.is_some() {
        return Err(format!(
            "test network {network} is a Substrate network and declares no chain id"
        ));
    }
    if !EVM_TEST_CHAIN_IDS.iter().any(|(n, _)| *n == network) {
        // A Substrate test network declares its genesis, which is not a production one: a missing
        // genesis is refused, as nothing then shows the name is not standing for a production
        // chain. The harness has no marker of its own; its configurations declare their genesis.
        match genesis {
            None => {
                return Err(format!(
                    "test network {network} declares no genesis, so it cannot be told from a production network"
                ));
            }
            Some(g) if PRODUCTION_GENESIS.contains(g) => {
                return Err(format!(
                    "test network {network} declares the genesis of a production network"
                ));
            }
            Some(_) => {}
        }
    }
    Ok(())
}

/// The pinned `networks.backend` of a test network, if it is an EVM one.
fn pinned_backend(network: &str) -> Option<String> {
    EVM_TEST_CHAIN_IDS
        .iter()
        .find(|(n, _)| *n == network)
        .map(|(_, id)| format!("evm:{id}"))
}

/// The networks `pool`'s store declares that are not in `allowed`, by name; none when the store
/// has no `networks` table yet. Read-only.
pub async fn networks_outside(pool: &PgPool, allowed: &[&str]) -> sqlx::Result<Vec<String>> {
    let present: bool = sqlx::query_scalar("SELECT to_regclass('networks') IS NOT NULL")
        .fetch_one(pool)
        .await?;
    if !present {
        return Ok(Vec::new());
    }
    sqlx::query_scalar("SELECT network FROM networks WHERE NOT (network = ANY ($1)) ORDER BY 1")
        .bind(allowed)
        .fetch_all(pool)
        .await
}

/// The production networks `pool`'s store declares: every network not in [`TEST_NETWORKS`]. A
/// store is a test store exactly when this is empty.
///
/// A test-named network whose `backend` is not its pinned `evm:<chain id>`, a NULL one included,
/// counts as production too, so a row named for a test network but standing for another chain never makes a test store.
pub async fn production_networks(pool: &PgPool) -> sqlx::Result<Vec<String>> {
    let mut found = networks_outside(pool, TEST_NETWORKS).await?;
    let present: bool = sqlx::query_scalar("SELECT to_regclass('networks') IS NOT NULL")
        .fetch_one(pool)
        .await?;
    if present {
        let declared: Vec<(String, Option<String>)> = sqlx::query_as(
            "SELECT network, backend FROM networks WHERE network = ANY ($1) ORDER BY 1",
        )
        .bind(TEST_NETWORKS)
        .fetch_all(pool)
        .await?;
        for (network, backend) in declared {
            if let Some(pinned) = pinned_backend(&network)
                && backend.as_deref() != Some(pinned.as_str())
            {
                found.push(format!(
                    "{network} (backend {}, pinned {pinned})",
                    backend.as_deref().unwrap_or("NULL")
                ));
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn req_ky_6_test_networks_are_never_production_ids() {
        for production in ["kreivo", "polygon", "base", "bsc", "bnb", "ethereum"] {
            assert!(!is_test_network(production), "{production}");
        }
        for test in [
            "kreivo-local",
            "polygon-amoy",
            "base-sepolia",
            "bnb-testnet",
        ] {
            assert!(is_test_network(test), "{test}");
        }
    }

    #[test]
    fn req_ky_6_a_test_name_is_pinned_to_its_chain_id() {
        assert!(confirm_pin("polygon-amoy", Some(80002), None).is_ok());
        assert!(confirm_pin("base-sepolia", Some(84532), None).is_ok());
        assert!(confirm_pin("bnb-testnet", Some(97), None).is_ok());
        // A test name with a production chain id, or none.
        assert!(confirm_pin("polygon-amoy", Some(137), None).is_err());
        assert!(confirm_pin("base-sepolia", Some(8453), None).is_err());
        assert!(confirm_pin("polygon-test", None, None).is_err());
        // A Substrate test network declares no chain id and no production genesis.
        assert!(confirm_pin("kreivo-local", None, Some(&[0x4b; 32])).is_ok());
        assert!(confirm_pin("kreivo-local", Some(1), Some(&[0x4b; 32])).is_err());
        // ... and it must declare one: no genesis is refused.
        assert!(confirm_pin("kreivo-local", None, None).is_err());
        assert!(confirm_pin("kreivo-test", None, None).is_err());
        assert!(confirm_pin("kreivo-test", None, Some(&PRODUCTION_GENESIS[0])).is_err());
        // Production names are not this check's.
        assert!(confirm_pin("polygon", Some(137), None).is_ok());
    }

    #[test]
    fn every_evm_pin_names_a_test_network() {
        for (n, _) in EVM_TEST_CHAIN_IDS {
            assert!(is_test_network(n), "{n}");
        }
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn req_ky_6_a_test_named_row_off_its_pin_counts_as_production(pool: PgPool) {
        sqlx::query(
            "INSERT INTO networks (network, role, address_format, backend) \
             VALUES ('kreivo-test', 'issuing', 'ss58', NULL), ('polygon-test', 'origin', 'evm', 'evm:80002')",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert!(production_networks(&pool).await.unwrap().is_empty());
        // Another chain's backend under a test name, and no backend at all.
        for (backend, shown) in [("'evm:137'", "evm:137"), ("NULL", "NULL")] {
            sqlx::query(&format!(
                "UPDATE networks SET backend = {backend} WHERE network = 'polygon-test'"
            ))
            .execute(&pool)
            .await
            .unwrap();
            let found = production_networks(&pool).await.unwrap();
            assert_eq!(found.len(), 1, "{found:?}");
            assert!(
                found[0].contains(shown) && found[0].starts_with("polygon-test"),
                "{found:?}"
            );
        }
    }
}
