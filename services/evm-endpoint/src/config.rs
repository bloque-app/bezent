// Copyright (c) 2026 Pagos Cube LLC
// SPDX-License-Identifier: GPL-3.0-or-later
//! The endpoint's configuration (`T-009-01`): one instance per EVM network (PLAN `DEC-8`).
//!
//! A TOML file. No secret is in it: the database URL, the providers' URLs (which may carry a
//! key, `F-014`) and the signer token are read from the files it names (`REQ-KY-1`: never from
//! the environment). Each can instead be a `SecretRef` (issue #64): a file (`{ file = "…" }`) or a
//! field in Vault (`{ vault = { path, field } }`), with the login's settings in `[vault_login]`
//! (the name `vault` is the Safe's address here). The store is then a `[store]` (host, login and
//! password as `SecretRef`s; the URL is built in the process). What the store declares (the reserve, the admitted tokens) is read from the
//! store and checked against this file at start-up ([`crate::network::Declarations`]).
//!
//! ```toml
//! network = "polygon"
//! chain_id = 137
//! pinned_block = 95400000
//! pinned_hash = "0x…"
//! vault = "0x…"            # the Safe: the reserve address of every asset on this network
//! roles = "0x…"            # its Roles modifier
//! emitter = "0x…"          # the reference emitter
//! multisend = "0x…"        # MultiSendCallOnly 1.4.1
//! delivery_role = "bezent.delivery"
//! start_block = 95400000
//! database_url_file = "/run/secrets/…"
//!
//! # Signed transactions are sent here and nowhere else (amendment 0023, `d-evm-submit-public`).
//! # Public nodes, no key in the URL, so the list is written in the file. At least one, `https://`
//! # (`http://` only for a loopback address: a test, anvil), no duplicates. Name two or three
//! # independent operators, so one node dropping a transaction does not hold it back.
//! broadcast = ["https://polygon-rpc.com", "https://polygon-bor-rpc.publicnode.com", "https://polygon.drpc.org"]
//!
//! # The pool (DEC-12, amendment 0032): at least two providers, from at least two operators, with
//! # distinct names and URLs. A pass of the loop reads through one pair (two providers of different
//! # operators) and the next pass through the next pair. `operator` names the company that runs
//! # the node.
//! [[providers]]
//! name = "a"
//! operator = "drpc"
//! url_file = "/run/secrets/…"
//!
//! [[providers]]
//! name = "b"
//! operator = "tenderly"
//! url_file = "/run/secrets/…"
//!
//! [[convertibles]]         # REQ-CV-4: itemised, never reserve
//! token = "0x…"
//! pool = "0x…"
//!
//! [[directing]]            # F-018 (amendment 0029, proposed): directing code, empty by default
//! address = "0x…"          # the DirectedDeposit contract; its `Directed` events are read
//! from_block = 95400000    # events below this block are not read as directing
//!
//! [lane]                   # REQ-EO-4: one lane, the delivery key's nonce sequence
//! key = "polygon-payout"
//! public_key = "0x02…"
//!
//! [gas]
//! max_gas = 400000
//! max_fee_per_gas = "2000000000000"
//! # GHSA-36gm-47hq-pfx7: required on a production network (any chain id not in
//! # `TEST_CHAIN_IDS`); the endpoint refuses to start without them.
//! min_priority_fee_per_gas = "25000000000"   # the network's tip floor (Polygon PoS: 25 gwei)
//! priority_fee_base_multiple = 4             # the tip is at most this many times the base fee
//! priority_fee_tolerance = "100000000000"    # two providers' tips further apart are unknown
//!
//! [signer]
//! socket = "/run/bezent-signer/signer.sock"
//! uid = 1001
//! token_file = "/run/secrets/…"
//! ```
//!
//! The signer, in the central deployment, is another task, reached over mutual TLS (`PUB-1b`,
//! `transport = "tls"`; the certificate is issued from Vault under the task role and renewed in the
//! process, and the `[vault_login]` table says where Vault is):
//!
//! ```toml
//! [signer]
//! transport = "tls"
//! token = { vault = { path = "secret/bezent/evm-endpoint", field = "signer_token" } }
//! [signer.tls]
//! address = "signer.bezent.internal:7443"           # where to dial
//! server_name = "signer.bezent.prod.bloque.network" # the name its certificate must carry
//! ca_file = "/etc/bezent/pki-bezent-root.pem"       # the pinned root
//! [signer.tls.pki]
//! mount = "pki-bezent-link"
//! role = "evm-endpoint"
//! common_name = "evm-endpoint.link.bezent.prod.bloque.network"
//! ```

use std::path::{Path, PathBuf};

use alloy::primitives::{Address, B256};
use bezent_signer::config::Transport;
use bezent_signer::link::Dialer;
use bezent_signer::tls::DialTls;
use bezent_vault::{Resolver, SecretRef, StoreSource, VaultConfig, Zeroizing};
use serde::Deserialize;

use crate::evm::{self, Contracts};
use crate::pair::{DEFAULT_PRIORITY_FEE_BASE_MULTIPLE, FeePolicy};

/// One provider.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Provider {
    /// Its name, for logs and records.
    pub name: String,
    /// The company that runs the node ("drpc", "tenderly"): free text, required. A pair is two
    /// providers of different operators (amendment 0032).
    pub operator: String,
    /// A file holding its URL (which may carry a key).
    #[serde(default)]
    pub url_file: Option<PathBuf>,
    /// Its URL, written here only when it carries no key (a local node, a test).
    #[serde(default)]
    pub url: Option<String>,
    /// Its URL as a `SecretRef`: a file, or a field in Vault.
    #[serde(default)]
    pub url_secret: Option<SecretRef>,
}

/// A convertible token admitted at the vault, with the pool its conversion uses (F-008,
/// "Pinned pools").
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Convertible {
    /// The token.
    pub token: String,
    /// The declared pool.
    pub pool: String,
}

/// Directing code declared for the vault (F-018, amendment 0029, proposed): the contract whose
/// `Directed` event, paired with the `Transfer` right before it, makes a directed arrival.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Directing {
    /// The directing contract.
    pub address: String,
    /// The first block whose `Directed` events count. Earlier ones are read as nothing.
    pub from_block: u64,
}

/// The delivery key's lane.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LaneConfig {
    /// The signer's id for the key.
    pub key: String,
    /// Its secp256k1 public key, compressed, `0x` hex.
    pub public_key: String,
}

/// Bounds on what a payout may cost.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GasConfig {
    /// The highest gas limit a payout may carry.
    pub max_gas: u64,
    /// The highest `maxFeePerGas`, in wei, a decimal string.
    pub max_fee_per_gas: String,
    /// The margin over the estimate, in percent.
    #[serde(default = "default_margin")]
    pub margin_percent: u64,
    /// The least priority fee a transaction carries, in wei per gas, a decimal string: the
    /// network's floor, below which a tip never lands (Polygon PoS: 25 gwei). Required on a
    /// production network (GHSA-36gm-47hq-pfx7, [`crate::pair::FeePolicy`]); 0 on a test network
    /// that leaves it out.
    #[serde(default)]
    pub min_priority_fee_per_gas: Option<String>,
    /// The most priority fee, as a multiple of the base fee (at least 1). Required on a production
    /// network; 4 on a test network that leaves it out. A network whose base fee is zero has no
    /// such bound: the floor and the lower of the two answers apply.
    #[serde(default)]
    pub priority_fee_base_multiple: Option<u64>,
    /// How far apart, in wei per gas, the two providers' priority fees may be once clamped before
    /// the fee is unknown and nothing is prepared (a decimal string). Required on a production
    /// network; no bound on a test network that leaves it out. Polygon PoS: 100 gwei (honest
    /// providers often differ by more than 25 gwei under load, and every pass they do prepares
    /// nothing; final review L1).
    #[serde(default)]
    pub priority_fee_tolerance: Option<String>,
}

/// The chain ids of test networks (GHSA-36gm-47hq-pfx7): only these may leave the priority fee
/// bounds of `[gas]` out. Any other chain id is a production network, and the endpoint refuses to
/// start without them. Polygon Amoy, Base Sepolia, BNB Smart Chain testnet, Sepolia, Holesky,
/// Hoodi, and the local development chains (anvil, 1337).
pub const TEST_CHAIN_IDS: &[u64] = &[
    80_002, 84_532, 97, 11_155_111, 17_000, 560_048, 31_337, 1_337,
];

fn default_margin() -> u64 {
    130
}

/// The signer link.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SignerConfig {
    /// How the signer is reached: `unix` (the default; a socket, for local and e2e use) or `tls`
    /// (mutual TLS to the central signer, `PUB-1b`).
    #[serde(default)]
    pub transport: Transport,
    /// The signer's socket (`transport = "unix"`).
    #[serde(default)]
    pub socket: Option<PathBuf>,
    /// The signer's user id (`transport = "unix"`).
    #[serde(default)]
    pub uid: Option<u32>,
    /// The signer's address and name, the pinned root and this endpoint's certificate
    /// (`transport = "tls"`).
    #[serde(default)]
    pub tls: Option<DialTls>,
    /// A file holding this endpoint's token. Exactly one of `token_file` and `token`.
    #[serde(default)]
    pub token_file: Option<PathBuf>,
    /// The same token as a `SecretRef`: a file, or a field in Vault.
    #[serde(default)]
    pub token: Option<SecretRef>,
}

/// The configuration.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The network's id in the store.
    pub network: String,
    /// Its chain id (`AC-I4.1`).
    pub chain_id: u64,
    /// A block of its history, pinned by number and hash (`AC-I4.1`).
    pub pinned_block: u64,
    /// That block's hash.
    pub pinned_hash: String,
    /// The vault.
    pub vault: String,
    /// The vault's Roles modifier.
    pub roles: String,
    /// The reference emitter.
    pub emitter: String,
    /// MultiSendCallOnly.
    pub multisend: String,
    /// The delivery role's name.
    #[serde(default = "default_role")]
    pub delivery_role: String,
    /// The first block to read.
    pub start_block: u64,
    /// The most blocks one `eth_getLogs` range covers (default 500). A range that fails (a
    /// provider's error or result cap, or a request that ends after 30 s, `rpc::REQUEST_TIMEOUT`)
    /// is read again in halves, down to one block, before it is recorded as a gap; each range read
    /// doubles the next one's size back up to this (GHSA-36gm-47hq-pfx7). Choose a value the
    /// providers answer well within 30 s: every halving is one more request.
    #[serde(default = "default_range")]
    pub max_range: u64,
    /// The most ranges one step of the follower reads before it returns `Step::Read` and the loop
    /// beats the health check (amendment 0032, A5). Default 20, at least 1. A long backlog is
    /// walked in as many steps as it takes.
    #[serde(default = "default_ranges_per_step")]
    pub max_ranges_per_step: u64,
    /// The time, in milliseconds, after which the other tokens' stream starts no read in a pass; it
    /// runs after the payouts and the proofs, only in a pass that reached the final point and beat
    /// the health check (GHSA-36gm-47hq-pfx7, review finding 3, final review A). A read already
    /// started is not cut by it: it ends, or is cut and recorded as a try at
    /// `observe::OTHER_READ_LIMIT` (65 s, two request timeouts and a margin; final review M1).
    /// Default 20 000, from 1 to 50 000, so the two together stay within the health allowance
    /// (120 s).
    #[serde(default = "default_other_budget_ms")]
    pub other_budget_ms: u64,
    /// How many failed tries a gap of the other tokens' stream gets, an hour apart, before it is
    /// given up and recorded as a read anomaly for a person (review finding 4). Default 24 (a day),
    /// at least 1.
    #[serde(default = "default_other_gap_max_tries")]
    pub other_gap_max_tries: u64,
    /// How often the endpoint looks, in milliseconds.
    #[serde(default = "default_poll")]
    pub poll_ms: u64,
    /// A file holding the database URL (the endpoint's login). Exactly one of `database_url_file`
    /// and `[store]`.
    #[serde(default)]
    pub database_url_file: Option<PathBuf>,
    /// The store as a host and a login and password from files or Vault, in place of
    /// `database_url_file`; the login is the same.
    #[serde(default)]
    pub store: Option<StoreSource>,
    /// Where Vault is and how to log in to it, when any secret is read from it. Not `vault`: that
    /// is the Safe's address.
    #[serde(default)]
    pub vault_login: Option<VaultConfig>,
    /// The longest one statement may run on the store, in milliseconds (issue #84): 60 000 by
    /// default. It also bounds a wait for a lock. Raise it only if a statement legitimately takes
    /// longer; see the runbook's `reserve-check-failed` page. Past `PASS_ALLOWANCE` (120 s), one
    /// statement can outlast the health window and the service is restarted.
    #[serde(default = "default_statement_timeout_ms")]
    pub statement_timeout_ms: u64,
    /// The pool size.
    #[serde(default = "default_connections")]
    pub max_connections: u32,
    /// The public nodes signed transactions are sent to, and the only ones (amendment 0023): at
    /// least one, each `https://` (`http://` only for a loopback address), no two the same. Not
    /// secret, so written here; the `providers` are never sent to. Every read stays on them.
    pub broadcast: Vec<String>,
    /// The pool: at least two providers, from at least two operators (amendment 0032).
    pub providers: Vec<Provider>,
    /// The convertibles.
    #[serde(default)]
    pub convertibles: Vec<Convertible>,
    /// The directing code declared for the vault. Empty by default, and empty changes nothing.
    #[serde(default)]
    pub directing: Vec<Directing>,
    /// The lane.
    pub lane: LaneConfig,
    /// The gas bounds.
    pub gas: GasConfig,
    /// The signer link.
    pub signer: SignerConfig,
    /// The liveness file the running endpoint rewrites after each pass that reached the head of the
    /// network it observes and `bezent-evm-endpoint health` reads (issue #61). Left out,
    /// `/tmp/bezent-<uid>/evm-endpoint.health`; a task whose root file system is read-only names a writable path here.
    #[serde(default)]
    pub health_file: Option<PathBuf>,
}

fn default_role() -> String {
    "bezent.delivery".into()
}
fn default_range() -> u64 {
    500
}
fn default_ranges_per_step() -> u64 {
    20
}
/// The largest `other_budget_ms`: with [`crate::observe::OTHER_READ_LIMIT`] (65 s) it stays within
/// [`crate::health::PASS_ALLOWANCE`] (120 s).
pub const MAX_OTHER_BUDGET_MS: u64 = 50_000;

fn default_other_budget_ms() -> u64 {
    20_000
}
fn default_other_gap_max_tries() -> u64 {
    24
}
fn default_poll() -> u64 {
    2_000
}
fn default_statement_timeout_ms() -> u64 {
    bezent_store::login::STATEMENT_TIMEOUT_MS
}
fn default_connections() -> u32 {
    4
}

/// The configuration, checked: addresses parsed, the lane's address derived.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checked {
    /// The contracts of the delivery call.
    pub contracts: Contracts,
    /// The vault.
    pub vault: Address,
    /// The pinned hash.
    pub pinned_hash: B256,
    /// The lane's public key.
    pub lane_public_key: Vec<u8>,
    /// The lane's address.
    pub lane_address: Address,
    /// The convertibles and their pools.
    pub convertibles: Vec<(Address, Address)>,
    /// The directing contracts and the first block whose events count.
    pub directing: Vec<(Address, u64)>,
    /// The highest `maxFeePerGas`.
    pub max_fee_per_gas: u128,
    /// The priority fee's bounds (GHSA-36gm-47hq-pfx7).
    pub fee_policy: FeePolicy,
}

fn address(field: &str, s: &str) -> Result<Address, String> {
    s.parse()
        .map_err(|e| format!("{field}: not an address ({e})"))
}

impl Config {
    /// Reads and checks `path`. Relative paths in it resolve against its directory.
    pub fn from_file(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let mut c = Self::parse(&text)?;
        if let Some(dir) = path.parent() {
            let resolve = |p: &mut PathBuf| {
                if p.is_relative() {
                    *p = dir.join(&*p);
                }
            };
            if let Some(p) = c.database_url_file.as_mut() {
                resolve(p);
            }
            if let Some(p) = c.signer.token_file.as_mut() {
                resolve(p);
            }
            if let Some(tls) = c.signer.tls.as_mut() {
                tls.rebase(dir);
            }
            if let Some(store) = c.store.as_mut() {
                store.rebase(dir);
            }
            if let Some(token) = c.signer.token.as_mut() {
                token.rebase(dir);
            }
            if let Some(p) = c.health_file.as_mut() {
                resolve(p);
            }
            for p in &mut c.providers {
                if let Some(f) = &mut p.url_file {
                    resolve(f);
                }
                if let Some(secret) = p.url_secret.as_mut() {
                    secret.rebase(dir);
                }
            }
        }
        Ok(c)
    }

    /// Parses and checks a configuration.
    pub fn parse(text: &str) -> Result<Self, String> {
        let c: Self = toml::from_str(text).map_err(|e| format!("the configuration: {e}"))?;
        c.check()?;
        Ok(c)
    }

    /// The options of the service's store pool: the store's bounds with the configured statement
    /// bound (`statement_timeout_ms`).
    pub fn pool_options(&self) -> sqlx::postgres::PgPoolOptions {
        bezent_store::login::pool_options_bounded(
            bezent_store::login::Bounds::DEFAULT.with_statement_ms(self.statement_timeout_ms),
        )
        .max_connections(self.max_connections)
    }

    /// The checks that need no network (`T-009-01`): two independent providers, every address
    /// well formed, the lane's key a secp256k1 key.
    pub fn check(&self) -> Result<Checked, String> {
        bezent_store::login::statement_bound(self.statement_timeout_ms)?;
        if self.network.is_empty() {
            return Err("network: empty".into());
        }
        // DEC-12, amendment 0032: a pool of at least two providers, distinct names and sources,
        // from at least two operators (so at least one valid pair exists).
        if self.providers.len() < 2 {
            return Err(format!(
                "DEC-12: at least two independent providers are needed; {} declared",
                self.providers.len()
            ));
        }
        for p in &self.providers {
            let sources = [
                p.url_file.is_some(),
                p.url.is_some(),
                p.url_secret.is_some(),
            ];
            if sources.iter().filter(|s| **s).count() != 1 {
                return Err(format!(
                    "provider {}: exactly one of url_file, url and url_secret",
                    p.name
                ));
            }
            if p.operator.trim().is_empty() {
                return Err(format!("provider {}: operator is empty", p.name));
            }
        }
        for (i, a) in self.providers.iter().enumerate() {
            for b in &self.providers[i + 1..] {
                if a.name == b.name
                    || (a.url_file.is_some() && a.url_file == b.url_file)
                    || (a.url.is_some() && a.url == b.url)
                    || (a.url_secret.is_some() && a.url_secret == b.url_secret)
                {
                    return Err(format!(
                        "DEC-12: the providers must be independent: {} and {} share a name or a URL",
                        a.name, b.name
                    ));
                }
            }
        }
        let operators: Vec<&str> = self.providers.iter().map(|p| p.operator.as_str()).collect();
        if crate::pair::valid_pairs(&operators).is_empty() {
            return Err(
                "DEC-12: the providers must come from at least two operators: no valid pair".into(),
            );
        }
        self.broadcast_nodes()?;
        self.check_secrets()?;
        if self.max_range == 0 {
            return Err("max_range: at least 1".into());
        }
        if self.max_ranges_per_step == 0 {
            return Err("max_ranges_per_step: at least 1".into());
        }
        if !(1..=MAX_OTHER_BUDGET_MS).contains(&self.other_budget_ms) {
            return Err(format!(
                "other_budget_ms: from 1 to {MAX_OTHER_BUDGET_MS}, so that with one read's limit it \
                 stays within the health allowance"
            ));
        }
        if self.other_gap_max_tries == 0 {
            return Err("other_gap_max_tries: at least 1".into());
        }
        if self.start_block < self.pinned_block {
            return Err("start_block: at or after the pinned block".into());
        }
        let pinned_hash: B256 = self
            .pinned_hash
            .parse()
            .map_err(|e| format!("pinned_hash: {e}"))?;
        let vault = address("vault", &self.vault)?;
        let contracts = Contracts {
            roles: address("roles", &self.roles)?,
            multisend: address("multisend", &self.multisend)?,
            emitter: address("emitter", &self.emitter)?,
            delivery_role: evm::role_key(&self.delivery_role)
                .ok_or("delivery_role: 1 to 32 ASCII bytes")?,
        };
        let lane_public_key = self
            .lane
            .public_key
            .strip_prefix("0x")
            .and_then(|h| hex::decode(h).ok())
            .ok_or("lane.public_key: 0x hex")?;
        let lane_address =
            evm::address_of(&lane_public_key).ok_or("lane.public_key: not a secp256k1 key")?;
        if [
            vault,
            contracts.roles,
            contracts.emitter,
            contracts.multisend,
        ]
        .contains(&lane_address)
        {
            return Err("lane: the delivery key is one of the vault's contracts".into());
        }
        let mut convertibles = Vec::new();
        for c in &self.convertibles {
            convertibles.push((
                address("convertibles.token", &c.token)?,
                address("convertibles.pool", &c.pool)?,
            ));
        }
        let mut directing: Vec<(Address, u64)> = Vec::new();
        for d in &self.directing {
            let a = address("directing.address", &d.address)?;
            if directing.iter().any(|(x, _)| *x == a) {
                return Err(format!("directing.address: {a} is declared twice"));
            }
            if [
                vault,
                contracts.roles,
                contracts.emitter,
                contracts.multisend,
                lane_address,
            ]
            .contains(&a)
                || convertibles.iter().any(|(t, p)| *t == a || *p == a)
            {
                return Err(format!(
                    "directing.address: {a} is the vault, one of its contracts, the lane or a convertible"
                ));
            }
            directing.push((a, d.from_block));
        }
        let max_fee_per_gas: u128 = self
            .gas
            .max_fee_per_gas
            .parse()
            .map_err(|_| "gas.max_fee_per_gas: a decimal number of wei")?;
        if self.gas.max_gas == 0 || self.gas.margin_percent < 100 {
            return Err("gas: max_gas above 0 and margin_percent at least 100".into());
        }
        let fee_policy = self.fee_policy()?;
        Ok(Checked {
            contracts,
            vault,
            pinned_hash,
            lane_public_key,
            lane_address,
            convertibles,
            directing,
            max_fee_per_gas,
            fee_policy,
        })
    }

    /// The priority fee's bounds (GHSA-36gm-47hq-pfx7): declared in `[gas]`, all three required
    /// unless the chain id is a test network's ([`TEST_CHAIN_IDS`]), which fails closed: an
    /// unknown network is a production one.
    pub fn fee_policy(&self) -> Result<FeePolicy, String> {
        let production = !TEST_CHAIN_IDS.contains(&self.chain_id);
        let wei = |field: &str, v: &Option<String>| -> Result<Option<u128>, String> {
            v.as_deref()
                .map(|t| {
                    t.parse::<u128>()
                        .map_err(|_| format!("gas.{field}: a decimal number of wei"))
                })
                .transpose()
        };
        let min = wei(
            "min_priority_fee_per_gas",
            &self.gas.min_priority_fee_per_gas,
        )?;
        let tolerance = wei("priority_fee_tolerance", &self.gas.priority_fee_tolerance)?;
        let multiple = self.gas.priority_fee_base_multiple;
        if production {
            let missing: Vec<&str> = [
                ("min_priority_fee_per_gas", min.is_none()),
                ("priority_fee_base_multiple", multiple.is_none()),
                ("priority_fee_tolerance", tolerance.is_none()),
            ]
            .into_iter()
            .filter_map(|(f, m)| m.then_some(f))
            .collect();
            if !missing.is_empty() {
                return Err(format!(
                    "GHSA-36gm-47hq-pfx7: chain {} is a production network; [gas] must declare {}",
                    self.chain_id,
                    missing.join(", ")
                ));
            }
        }
        let base_multiple = match multiple {
            Some(0) => return Err("gas.priority_fee_base_multiple: at least 1".into()),
            Some(k) => u128::from(k),
            None => DEFAULT_PRIORITY_FEE_BASE_MULTIPLE,
        };
        let policy = FeePolicy {
            min_priority_fee: min.unwrap_or(0),
            base_multiple,
            tolerance: tolerance.unwrap_or(u128::MAX),
        };
        let max_fee: u128 = self.gas.max_fee_per_gas.parse().unwrap_or(u128::MAX);
        if policy.min_priority_fee > max_fee {
            return Err(
                "gas.min_priority_fee_per_gas: above max_fee_per_gas, so nothing could be paid"
                    .into(),
            );
        }
        Ok(policy)
    }

    /// The broadcast nodes, checked: each with a name for logs (its position and host) and its
    /// URL. At least one; `https://`, or `http://` to a loopback host; no duplicates (amendment
    /// 0023). The URLs are public by definition, but an error names the position, not the URL.
    pub fn broadcast_nodes(&self) -> Result<Vec<(String, String)>, String> {
        if self.broadcast.is_empty() {
            return Err("broadcast: at least one public node is needed (amendment 0023)".into());
        }
        let mut nodes: Vec<(String, String)> = Vec::new();
        for (i, raw) in self.broadcast.iter().enumerate() {
            let n = i + 1;
            let url =
                url::Url::parse(raw).map_err(|e| format!("broadcast #{n}: a bad URL ({e})"))?;
            let loopback = match url.host() {
                Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
                Some(url::Host::Ipv4(a)) => a.is_loopback(),
                Some(url::Host::Ipv6(a)) => a.is_loopback(),
                None => false,
            };
            match url.scheme() {
                "https" => {}
                "http" if loopback => {}
                _ => {
                    return Err(format!(
                        "broadcast #{n}: the URL must be https:// (http:// only for a loopback address)"
                    ));
                }
            }
            if !url.username().is_empty() || url.password().is_some() {
                return Err(format!("broadcast #{n}: no credentials in the URL"));
            }
            let url = url.to_string();
            if nodes.iter().any(|(_, u)| *u == url) {
                return Err(format!("broadcast #{n}: the same node is listed twice"));
            }
            let host = url::Url::parse(&url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned))
                .unwrap_or_default();
            nodes.push((format!("broadcast-{n} ({host})"), url));
        }
        Ok(nodes)
    }

    /// A provider's URL: written in the file, or read from its file or from Vault.
    pub async fn provider_url(p: &Provider, resolver: &Resolver) -> Result<String, String> {
        match (&p.url, &p.url_file, &p.url_secret) {
            (Some(u), _, _) => Ok(u.clone()),
            (None, Some(f), _) => std::fs::read_to_string(f)
                .map(|s| s.trim().to_owned())
                .map_err(|e| format!("provider {}: cannot read {}: {e}", p.name, f.display())),
            (None, None, Some(secret)) => resolver
                .resolve(secret)
                .await
                .map(|u| u.to_string())
                .map_err(|e| format!("provider {}: {e}", p.name)),
            (None, None, None) => Err(format!("provider {}: no URL", p.name)),
        }
    }

    /// The providers' URLs, in configuration order, which must all differ once read: two
    /// references to Vault can name one URL, and the checks of [`Config::check`] compare
    /// references, not values (`DEC-12`).
    pub async fn provider_urls(&self, resolver: &Resolver) -> Result<Vec<String>, String> {
        let mut urls: Vec<String> = Vec::with_capacity(self.providers.len());
        for p in &self.providers {
            let url = Self::provider_url(p, resolver).await?;
            if urls.contains(&url) {
                return Err("DEC-12: the providers must be independent: distinct URLs".into());
            }
            urls.push(url);
        }
        Ok(urls)
    }

    /// The checks of the secrets' sources, which touch no network: one source for the store and
    /// for the signer token, a valid `[vault_login]` table, and one wherever a secret comes from
    /// Vault.
    fn check_secrets(&self) -> Result<(), String> {
        if self.database_url_file.is_some() == self.store.is_some() {
            return Err("set exactly one of database_url_file and [store]".into());
        }
        if self.signer.token_file.is_some() == self.signer.token.is_some() {
            return Err("set exactly one of signer.token_file and signer.token".into());
        }
        Dialer::check(
            self.signer.transport,
            self.signer.socket.as_deref(),
            self.signer.uid,
            self.signer.tls.as_ref(),
            self.vault_login.is_some(),
        )?;
        if let Some(vault) = &self.vault_login {
            vault.check().map_err(|e| e.to_string())?;
        }
        if let Some(store) = &self.store {
            store.check().map_err(|e| e.to_string())?;
        }
        let from_vault = self
            .store
            .as_ref()
            .is_some_and(|s| s.login.is_vault() || s.password.is_vault())
            || self.signer.token.as_ref().is_some_and(SecretRef::is_vault)
            || self
                .providers
                .iter()
                .any(|p| p.url_secret.as_ref().is_some_and(SecretRef::is_vault));
        if from_vault && self.vault_login.is_none() {
            return Err("a secret is read from Vault but there is no [vault_login] table".into());
        }
        Ok(())
    }

    /// The resolver for this configuration's `[vault_login]` table. Contacts nothing until a
    /// secret is read from Vault.
    pub fn resolver(&self) -> Result<Resolver, String> {
        Resolver::new(self.vault_login.as_ref()).map_err(|e| e.to_string())
    }

    /// The store's URL: read from `database_url_file`, or built from `[store]`. Never printed.
    pub async fn store_url(&self, resolver: &Resolver) -> Result<Zeroizing<String>, String> {
        match (&self.database_url_file, &self.store) {
            (Some(file), _) => bezent_vault::read_file(file).map_err(|e| e.to_string()),
            (None, Some(store)) => resolver.store_url(store).await.map_err(|e| e.to_string()),
            (None, None) => Err("no store is configured".to_owned()),
        }
    }

    /// The way to the signer: the socket, or mutual TLS with this endpoint's certificate, issued
    /// now from Vault and renewed in the background.
    pub async fn signer_dialer(&self) -> Result<Dialer, String> {
        Dialer::build(
            self.signer.transport,
            self.signer.socket.as_deref(),
            self.signer.uid,
            self.signer.tls.as_ref(),
            self.vault_login.as_ref(),
            bezent_signer::log::Log::stderr(),
        )
        .await
    }

    /// The endpoint's token for the signer link.
    pub async fn signer_token(&self, resolver: &Resolver) -> Result<Zeroizing<String>, String> {
        match (&self.signer.token_file, &self.signer.token) {
            (Some(file), _) => bezent_vault::read_file(file).map_err(|e| e.to_string()),
            (None, Some(token)) => resolver.resolve(token).await.map_err(|e| e.to_string()),
            (None, None) => Err("no signer token is configured".to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../fixtures/endpoint.toml");

    #[test]
    fn t_009_01_the_fixture_checks() {
        let c = Config::parse(FIXTURE).unwrap();
        let checked = c.check().unwrap();
        assert_eq!(c.chain_id, 137);
        // Foundry's test account 4: a test key with no power anywhere (REQ-KY-6).
        assert_eq!(
            checked.lane_address,
            "0x15d34AAf54267DB7D7c367839AAf71A00a2C6A65"
                .parse::<Address>()
                .unwrap()
        );
        assert_eq!(
            checked.contracts.delivery_role,
            evm::role_key("bezent.delivery").unwrap()
        );
    }

    /// GHSA-36gm-47hq-pfx7 (review finding 2): Polygon declares its tip floor, its multiple of the
    /// base fee and its tolerance; a production network that leaves any out does not start, a test
    /// network takes the defaults, and a multiple of zero or a floor above the cap is refused.
    #[test]
    fn ghsa_36gm_a_production_network_declares_its_priority_fee_bounds() {
        let checked = Config::parse(FIXTURE).unwrap().check().unwrap();
        assert_eq!(
            checked.fee_policy,
            FeePolicy {
                min_priority_fee: 25_000_000_000,
                base_multiple: 4,
                tolerance: 100_000_000_000,
            }
        );
        for key in [
            "min_priority_fee_per_gas",
            "priority_fee_base_multiple",
            "priority_fee_tolerance",
        ] {
            let without: String = FIXTURE
                .lines()
                .filter(|l| !l.starts_with(key))
                .map(|l| format!("{l}\n"))
                .collect();
            let e = Config::parse(&without).unwrap_err();
            assert!(e.contains("production network") && e.contains(key), "{e}");
            // The same file on a test network's chain id starts, with the defaults.
            let test = without.replace("chain_id = 137", "chain_id = 80002");
            let policy = Config::parse(&test).unwrap().check().unwrap().fee_policy;
            match key {
                "min_priority_fee_per_gas" => assert_eq!(policy.min_priority_fee, 0),
                "priority_fee_base_multiple" => assert_eq!(policy.base_multiple, 4),
                _ => assert_eq!(policy.tolerance, u128::MAX),
            }
        }
        let zero = FIXTURE.replace(
            "priority_fee_base_multiple = 4",
            "priority_fee_base_multiple = 0",
        );
        assert!(Config::parse(&zero).unwrap_err().contains("at least 1"));
        let above = FIXTURE.replace(
            "min_priority_fee_per_gas = \"25000000000\"",
            "min_priority_fee_per_gas = \"4000000000000\"",
        );
        assert!(
            Config::parse(&above)
                .unwrap_err()
                .contains("above max_fee_per_gas")
        );
    }

    /// GHSA-36gm-47hq-pfx7 (review findings 3 and 4): the other tokens' stream gets 20 s a pass and
    /// a gap 24 tries by default; zero is refused.
    #[test]
    fn ghsa_36gm_the_other_streams_budget_and_tries_default_and_refuse_zero() {
        let c = Config::parse(FIXTURE).unwrap();
        assert_eq!((c.other_budget_ms, c.other_gap_max_tries), (20_000, 24));
        for key in ["other_budget_ms", "other_gap_max_tries"] {
            let zero = format!("{key} = 0\n{FIXTURE}");
            assert!(Config::parse(&zero).unwrap_err().contains(key));
        }
        // Final review M1: a budget that, with one read's limit, outlasts the health allowance is
        // refused; the largest allowed does not.
        let long = format!("other_budget_ms = 50001\n{FIXTURE}");
        assert!(
            Config::parse(&long)
                .unwrap_err()
                .contains("other_budget_ms")
        );
        let most = format!("other_budget_ms = {MAX_OTHER_BUDGET_MS}\n{FIXTURE}");
        assert_eq!(Config::parse(&most).unwrap().other_budget_ms, 50_000);
        assert!(
            std::time::Duration::from_millis(MAX_OTHER_BUDGET_MS)
                + crate::observe::OTHER_READ_LIMIT
                < crate::health::PASS_ALLOWANCE
        );
    }

    #[test]
    fn issue_84_the_statement_bound_defaults_to_a_minute_and_zero_is_refused() {
        let c = Config::parse(FIXTURE).unwrap();
        assert_eq!(c.statement_timeout_ms, 60_000);
        let zero = format!("statement_timeout_ms = 0\n{FIXTURE}");
        assert!(
            Config::parse(&zero)
                .unwrap_err()
                .contains("statement_timeout_ms")
        );
    }

    /// F-018, T-018-05: directing code is empty by default; a declared one is parsed, and a
    /// duplicate, a bad address or one of the vault's own contracts is refused.
    #[test]
    fn ac_a6_6_directing_is_empty_by_default_and_checked_when_declared() {
        let c = Config::parse(FIXTURE).unwrap();
        assert!(c.directing.is_empty());
        assert!(c.check().unwrap().directing.is_empty());
        let one = "[[directing]]\naddress = \"0x00000000000000000000000000000000000d1ec7\"\nfrom_block = 95400100\n";
        let with = |extra: &str| format!("{FIXTURE}\n{extra}");
        let c = Config::parse(&with(one)).unwrap();
        let checked = c.check().unwrap();
        assert_eq!(checked.directing.len(), 1);
        assert_eq!(checked.directing[0].1, 95_400_100);
        // Declared twice.
        assert!(Config::parse(&with(&format!("{one}{one}"))).is_err());
        // Not an address.
        let bad = one.replace("0x00000000000000000000000000000000000d1ec7", "0xnope");
        assert!(Config::parse(&with(&bad)).is_err());
        // The vault itself.
        let vault = Config::parse(FIXTURE).unwrap().vault;
        let bad = one.replace("0x00000000000000000000000000000000000d1ec7", &vault);
        assert!(Config::parse(&with(&bad)).is_err());
        // An unknown key.
        assert!(Config::parse(&with(&format!("{one}owner = \"x\"\n"))).is_err());
    }

    #[test]
    fn dec_12_one_provider_or_the_same_one_twice_is_refused() {
        let one = FIXTURE.replace(
            "[[providers]]\nname = \"b\"\noperator = \"tenderly\"\nurl_file = \"/run/secrets/bezent-evm-polygon-rpc-b\"\n",
            "",
        );
        assert!(Config::parse(&one).unwrap_err().contains("DEC-12"));
        let twice = FIXTURE.replace(
            "/run/secrets/bezent-evm-polygon-rpc-b",
            "/run/secrets/bezent-evm-polygon-rpc-a",
        );
        assert!(Config::parse(&twice).unwrap_err().contains("DEC-12"));
    }

    /// Amendment 0023: sending goes to a list of public nodes, which must be there, safe to reach
    /// and distinct.
    #[test]
    fn req_eo_1_amendment_0023_the_broadcast_list_is_required_https_and_without_duplicates() {
        let line = FIXTURE
            .lines()
            .find(|l| l.starts_with("broadcast = "))
            .unwrap();
        let with = |list: &str| FIXTURE.replace(line, &format!("broadcast = {list}"));
        let c = Config::parse(FIXTURE).unwrap();
        assert!(c.broadcast.len() >= 2);
        assert_eq!(c.broadcast_nodes().unwrap().len(), c.broadcast.len());
        // Empty, and absent.
        assert!(
            Config::parse(&with("[]"))
                .unwrap_err()
                .contains("broadcast")
        );
        assert!(Config::parse(&FIXTURE.replace(line, "")).is_err());
        // Plain http to a public host, or to anything that is not loopback.
        for bad in [
            "http://rpc.example",
            "http://10.0.0.1:8545",
            "http://localhost.example",
            "ws://rpc.example",
            "rpc.example",
        ] {
            let err = Config::parse(&with(&format!("[\"{bad}\"]"))).unwrap_err();
            assert!(err.contains("broadcast #1"), "{bad}: {err}");
        }
        // Loopback may be plain http (anvil, tests).
        for ok in [
            "http://127.0.0.1:8545",
            "http://localhost:8545",
            "http://[::1]:8545",
        ] {
            Config::parse(&with(&format!("[\"{ok}\"]"))).unwrap();
        }
        // The same node twice, however it is spelled.
        for dup in [
            "[\"https://a.example\", \"https://a.example\"]",
            "[\"https://a.example\", \"https://A.example/\"]",
        ] {
            let err = Config::parse(&with(dup)).unwrap_err();
            assert!(err.contains("twice"), "{err}");
        }
        // A key in the URL is for the paid providers, not here.
        assert!(
            Config::parse(&with("[\"https://user:pw@a.example\"]"))
                .unwrap_err()
                .contains("credentials")
        );
    }

    #[test]
    fn t_009_01_a_bad_address_or_key_is_refused() {
        let bad = FIXTURE.replace("vault = \"0x", "vault = \"0xzz");
        assert!(Config::parse(&bad).unwrap_err().contains("vault"));
        let key = FIXTURE.replace("public_key = \"0x03", "public_key = \"0x07");
        assert!(Config::parse(&key).unwrap_err().contains("lane.public_key"));
    }

    /// A local-socket signer's layout (the Polygon key's signer is the central one, reached over the
    /// signer link, `deploy/signer-polygon-plugin.md`): the socket on the task's shared
    /// volume, the signer's user id, and the token file `bezent-signer prepare` wrote (64 hex digits,
    /// no newline, for this container's user alone).
    #[tokio::test]
    async fn req_ky_1_the_signer_is_a_sidecar_socket_with_a_token_file() {
        let dir = std::env::temp_dir().join(format!("bze-evm-sidecar-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let token = "ab".repeat(32);
        std::fs::write(dir.join("token"), &token).unwrap();
        let sidecar = FIXTURE
            .replace(
                "token_file = \"/run/secrets/bezent-evm-polygon-signer-token\"",
                &format!("token_file = \"{}\"", dir.join("token").display()),
            )
            .replace(
                "socket = \"/run/bezent-signer/signer.sock\"",
                "socket = \"/run/bezent/signer/signer.sock\"",
            );
        let c = Config::parse(&sidecar).unwrap();
        c.check().unwrap();
        assert_eq!(
            c.signer.socket,
            Some(PathBuf::from("/run/bezent/signer/signer.sock"))
        );
        assert!(c.signer.token_file.is_some() && c.signer.token.is_none());
        let resolver = Resolver::new(None).unwrap();
        assert_eq!(
            c.signer_token(&resolver).await.unwrap().as_str(),
            token.as_str()
        );
        std::fs::remove_dir_all(dir).ok();
    }

    /// The central signer is another task, reached over mutual TLS (`PUB-1b`): the endpoint dials an
    /// address, expects one name, pins a root and issues its own certificate from Vault.
    #[test]
    fn req_ar_3_the_signer_can_be_reached_over_mutual_tls_and_only_with_its_own_settings() {
        let tls = FIXTURE.replace(
            "socket = \"/run/bezent-signer/signer.sock\"\nuid = 1001\n",
            "transport = \"tls\"\n",
        ) + "\n[signer.tls]\naddress = \"signer.bezent.internal:7443\"\n\
               server_name = \"signer.bezent.prod.bloque.network\"\nca_file = \"root.pem\"\n\
               [signer.tls.pki]\nmount = \"pki-bezent-link\"\nrole = \"evm-endpoint\"\n\
               common_name = \"evm-endpoint.link.bezent.prod.bloque.network\"\n";
        // TLS issues the certificate from Vault, so it needs the [vault_login] table.
        let c = Config::parse(&(tls.clone() + VAULT)).unwrap();
        c.check().unwrap();
        assert_eq!(c.signer.transport, Transport::Tls);
        assert!(c.signer.socket.is_none() && c.signer.uid.is_none() && c.signer.tls.is_some());
        // `parse` runs the checks, so a refusal is a parse error.
        assert!(Config::parse(&tls).is_err(), "no vault table");
        // A socket beside TLS is refused, and so is TLS with no tls table.
        let both = (tls.clone() + VAULT).replace(
            "transport = \"tls\"\n",
            "transport = \"tls\"\nsocket = \"/s\"\n",
        );
        assert!(Config::parse(&both).is_err());
        let none = FIXTURE.replace(
            "socket = \"/run/bezent-signer/signer.sock\"\nuid = 1001\n",
            "transport = \"tls\"\n",
        );
        assert!(Config::parse(&(none + VAULT)).is_err());
        // The default transport is the socket, which takes no tls table.
        assert_eq!(
            Config::parse(FIXTURE).unwrap().signer.transport,
            Transport::Unix
        );
    }

    const VAULT: &str = "\n[vault_login]\naddress = \"https://vault.example:8200\"\nmount = \"bezent\"\nrole = \"bezent-evm-endpoint-iam\"\nsts_region = \"us-east-2\"\nserver_id = \"vault.example\"\n";
    const STORE: &str = "\n[store]\nhost = \"db.example\"\ndatabase = \"bezent\"\nlogin = { vault = { path = \"secret/bezent/evm-endpoint\", field = \"db_login\" } }\npassword = { vault = { path = \"secret/bezent/evm-endpoint\", field = \"db_password\" } }\n";

    fn secret(field: &str) -> String {
        format!("{{ vault = {{ path = \"secret/bezent/evm-endpoint\", field = \"{field}\" }} }}")
    }

    /// The fixture with every secret taken from Vault.
    fn from_vault() -> String {
        FIXTURE
            .replace(
                "database_url_file = \"/run/secrets/bezent-evm-polygon-db\"\n",
                "",
            )
            .replace(
                "url_file = \"/run/secrets/bezent-evm-polygon-rpc-a\"",
                &format!("url_secret = {}", secret("rpc_a")),
            )
            .replace(
                "url_file = \"/run/secrets/bezent-evm-polygon-rpc-b\"",
                &format!("url_secret = {}", secret("rpc_b")),
            )
            .replace(
                "token_file = \"/run/secrets/bezent-evm-polygon-signer-token\"",
                &format!("token = {}", secret("signer_token")),
            )
            + STORE
            + VAULT
    }

    #[test]
    fn req_ky_1_the_store_providers_and_signer_token_can_come_from_vault() {
        let c = Config::parse(&from_vault()).unwrap();
        assert!(c.store.is_some() && c.vault_login.is_some());
        assert!(c.providers.iter().all(|p| p.url_secret.is_some()));
        c.check().unwrap();
    }

    #[test]
    fn req_ky_1_one_source_each_and_a_login_table_for_a_vault_secret() {
        let dec12 = |text: &str| Config::parse(text).unwrap_err();
        assert!(dec12(&from_vault().replace(VAULT, "")).contains("vault_login"));
        assert!(dec12(&(FIXTURE.to_owned() + STORE + VAULT)).contains("database_url_file"));
        assert!(
            dec12(&from_vault().replace("token = {", "token_file = \"t\"\ntoken = {"))
                .contains("signer.token")
        );
        let two_sources = from_vault().replacen("url_secret", "url = \"ws://x\"\nurl_secret", 1);
        assert!(dec12(&two_sources).contains("exactly one of url_file, url and url_secret"));
        // The same reference twice is the same provider.
        let same = from_vault().replace(&secret("rpc_b"), &secret("rpc_a"));
        assert!(dec12(&same).contains("independent"));
    }

    /// `DEC-12` on values: two references to Vault that name one URL are not two providers.
    #[tokio::test]
    async fn dec_12_two_references_that_resolve_to_one_url_are_refused_at_start() {
        let dir = std::env::temp_dir().join(format!("bze-evm-secrets-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["a", "b"] {
            std::fs::write(dir.join(name), "https://rpc.example/KEY\n").unwrap();
        }
        std::fs::write(dir.join("c"), "https://other.example/KEY\n").unwrap();
        let mut c = Config::parse(FIXTURE).unwrap();
        let resolver = c.resolver().unwrap();
        let file = |n: &str| Some(SecretRef::File(dir.join(n)));
        for (p, n) in c.providers.iter_mut().zip(["a", "b"]) {
            p.url_file = None;
            p.url_secret = file(n);
        }
        let err = c.provider_urls(&resolver).await.unwrap_err();
        assert!(err.contains("DEC-12") && !err.contains("KEY"), "{err}");
        c.providers[1].url_secret = file("c");
        assert_eq!(
            c.provider_urls(&resolver).await.unwrap(),
            ["https://rpc.example/KEY", "https://other.example/KEY"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A third provider, appended to the fixture.
    fn with_third(name: &str, operator: &str, file: &str) -> String {
        format!(
            "{FIXTURE}\n[[providers]]\nname = \"{name}\"\noperator = \"{operator}\"\nurl_file = \"/run/secrets/{file}\"\n"
        )
    }

    /// Amendment 0032: the pool is two or more providers, distinct names and URLs, from at least
    /// two operators.
    #[test]
    fn dec_12_the_pool_needs_two_providers_distinct_and_from_two_operators() {
        // A single operator is no pair.
        let one_operator = FIXTURE.replace("operator = \"tenderly\"", "operator = \"drpc\"");
        assert!(
            Config::parse(&one_operator)
                .unwrap_err()
                .contains("two operators")
        );
        // The same operator spelled otherwise is the same operator.
        let spelled = FIXTURE.replace("operator = \"tenderly\"", "operator = \" DRPC \"");
        assert!(Config::parse(&spelled).is_err());
        // An empty operator, and a missing one.
        let empty = FIXTURE.replace("operator = \"tenderly\"", "operator = \"\"");
        assert!(Config::parse(&empty).unwrap_err().contains("operator"));
        let missing = FIXTURE.replace("operator = \"tenderly\"\n", "");
        assert!(Config::parse(&missing).is_err());
        // Duplicate names, duplicate URLs among three.
        let name = with_third("a", "publicnode", "rpc-c");
        assert!(Config::parse(&name).unwrap_err().contains("independent"));
        let url = with_third("c", "publicnode", "bezent-evm-polygon-rpc-a");
        assert!(Config::parse(&url).unwrap_err().contains("independent"));
        // Three providers from three operators are accepted, and there is no upper bound.
        let three = with_third("c", "publicnode", "rpc-c");
        assert_eq!(Config::parse(&three).unwrap().providers.len(), 3);
    }

    /// Three providers from two operators: only the pairs across operators are valid, in order.
    #[test]
    fn dec_12_three_providers_of_two_operators_make_two_pairs() {
        let c = Config::parse(&with_third("c", "drpc", "rpc-c")).unwrap();
        let ops: Vec<&str> = c.providers.iter().map(|p| p.operator.as_str()).collect();
        assert_eq!(ops, ["drpc", "tenderly", "drpc"]);
        assert_eq!(crate::pair::valid_pairs(&ops), [(0, 1), (1, 2)]);
    }

    /// Amendment 0032, A5: the walk bound is at least one and defaults to 20.
    #[test]
    fn max_ranges_per_step_defaults_to_twenty_and_is_at_least_one() {
        assert_eq!(Config::parse(FIXTURE).unwrap().max_ranges_per_step, 20);
        let five = format!("max_ranges_per_step = 5\n{FIXTURE}");
        assert_eq!(Config::parse(&five).unwrap().max_ranges_per_step, 5);
        let zero = format!("max_ranges_per_step = 0\n{FIXTURE}");
        assert!(
            Config::parse(&zero)
                .unwrap_err()
                .contains("max_ranges_per_step")
        );
    }
}
