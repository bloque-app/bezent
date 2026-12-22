// Copyright (c) 2026 Pagos Cube LLC
// SPDX-License-Identifier: GPL-3.0-or-later
//! GHSA-4m53-4h57-cq3m: the signer bounds what a payout or a mint may spend on network costs, per
//! network, as it bounds a cancel by `cancel_max_fee_per_gas`. Bytes that answer the core's order
//! but carry a max fee, priority fee or gas limit (EVM), or a tip, weight or storage deposit limit
//! (the issuing network) past the network's ceilings are refused and not signed; at the ceilings,
//! and as the endpoints build them today, they are signed. A production network whose key signs a
//! payout or a mint must declare every ceiling, or the signer refuses to start; a test network
//! takes the defaults, which are never tighter than what the endpoints' configurations allow.

mod common;

use bezent_signer::config::{
    Config, DEFAULT_MAX_FEE_PER_GAS, DEFAULT_MAX_GAS, DEFAULT_MAX_PRIORITY_FEE_PER_GAS,
    DEFAULT_MAX_PROOF_SIZE, DEFAULT_MAX_REF_TIME, DEFAULT_MAX_STORAGE_DEPOSIT_LIMIT,
    DEFAULT_MAX_TIP,
};
use bezent_signer::delivery::{self, EvmPayout, EvmTx, KreivoMessage, KreivoTx};
use bezent_signer::engine::{EngineKind, Signable, SigningEngine};
use bezent_signer::keys::{Environment, FileBackend, KeyError, Scheme};
use bezent_signer::{Outcome, Refusal};
use common::*;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

fn refusal(outcome: Outcome) -> Refusal {
    match outcome {
        Outcome::Refused(r) => r,
        other => panic!("not refused: {other:?}"),
    }
}

fn is_signed(outcome: &Outcome) -> bool {
    matches!(outcome, Outcome::Signed(_))
}

/// The fees and gas of an EVM payout.
#[derive(Clone, Copy)]
struct Fees {
    max_fee: u128,
    priority_fee: u128,
    gas: u64,
}

/// The tip, weight and storage deposit limit of a Kreivo contract call.
#[derive(Clone, Copy)]
struct Costs {
    tip: u128,
    ref_time: u64,
    proof_size: u64,
    storage_deposit_limit: Option<u128>,
}

/// What the Kreivo endpoint builds today (the fixture's figures).
const KREIVO_TODAY: Costs = Costs {
    tip: 0,
    ref_time: 1_000_000_000,
    proof_size: 100_000,
    storage_deposit_limit: Some(10_000_000_000),
};

/// Records a payout of 1 to the fixture's beneficiary on `polygon-test` with `fees`, answering its
/// order in every other respect, and asks the signer to sign it.
async fn payout(
    f: &Fixture,
    signer: &bezent_signer::signer::Signer<FileBackend>,
    fees: Fees,
) -> Outcome {
    let reference = reference32(None);
    let payload = delivery::evm_signing_payload(&EvmTx {
        chain_id: 80002,
        nonce: next_nonce(),
        priority_fee: fees.priority_fee,
        max_fee: fees.max_fee,
        gas: fees.gas,
        to: ROLES,
        value: 0,
        data: delivery::evm_payout_call(
            &contracts(),
            &EvmPayout {
                token: TOKEN_ADDRESS,
                to: BENEFICIARY,
                amount: 1,
                reference,
            },
        ),
    });
    let d = Delivery {
        order: serde_json::json!({"to": format!("0x{}", hex::encode(BENEFICIARY)), "asset": ASSET}),
        message: payload.clone(),
        payload,
    };
    let id = f
        .deliver("polygon-test", "payout", Some(&reference), 1, &d, "1", None)
        .await;
    signer.sign(id).await
}

/// Records a mint of 1 to the fixture's recipient on `kreivo-test` with `costs`, answering its
/// order in every other respect, and asks the signer to sign it.
async fn mint(
    f: &Fixture,
    signer: &bezent_signer::signer::Signer<FileBackend>,
    costs: Costs,
) -> Outcome {
    let reference = reference32(None);
    let payload = delivery::kreivo_signing_payload(&KreivoTx {
        contract: hex::decode(CONTRACT.strip_prefix("0x").unwrap())
            .unwrap()
            .try_into()
            .unwrap(),
        value: 0,
        ref_time: costs.ref_time,
        proof_size: costs.proof_size,
        storage_deposit_limit: costs.storage_deposit_limit,
        data: KreivoMessage::Mint {
            asset: 101,
            to: RECIPIENT,
            amount: 1,
            reference,
        }
        .data(),
        era: [0x05, 0x00],
        nonce: u32::try_from(next_nonce()).unwrap(),
        tip: costs.tip,
        spec_version: 134,
        transaction_version: 13,
        genesis: GENESIS,
        birth_hash: [8; 32],
    });
    let d = Delivery {
        order: serde_json::json!({
            "asset": ISSUING_ASSET, "to": format!("0x{}", hex::encode(RECIPIENT))
        }),
        message: delivery::kreivo_message_to_sign(&payload),
        payload,
    };
    let id = f
        .deliver("kreivo-test", "mint", Some(&reference), 1, &d, "1", None)
        .await;
    signer.sign(id).await
}

fn assert_over_ceiling(outcome: Outcome, what: &str) {
    match refusal(outcome) {
        Refusal::OverCeiling { network, why } => {
            assert!(why.contains(what), "{what}: {why} (network {network})");
        }
        other => panic!("{what}: refused for another reason: {other}"),
    }
}

/// On test networks that declare no ceiling, the defaults hold: what the endpoints build today is
/// signed, so is a payout or mint exactly at every default, and one unit past any one of them is
/// refused without a signature.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ghsa_4m53_test_networks_take_the_default_ceilings(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let f = Fixture::new(pool, connect).await;
    let s = &f.signer;

    // As the endpoints build them today: the fixture's payout and the stand-in's.
    assert!(is_signed(
        &f.signer
            .sign(f.intent("polygon-test", "payout", None, "1", None).await)
            .await
    ));
    let standin = Fees {
        max_fee: 100_000_000_000,
        priority_fee: 1_000_000_000,
        gas: 200_000,
    };
    assert!(is_signed(&payout(&f, s, standin).await));
    assert!(is_signed(&mint(&f, s, KREIVO_TODAY).await));
    assert!(is_signed(
        &f.signer
            .sign(
                f.intent("kreivo-test", "refund-mint", None, "1", None)
                    .await
            )
            .await
    ));

    // Exactly at every default.
    let at = Fees {
        max_fee: DEFAULT_MAX_FEE_PER_GAS,
        priority_fee: DEFAULT_MAX_PRIORITY_FEE_PER_GAS,
        gas: DEFAULT_MAX_GAS,
    };
    assert!(is_signed(&payout(&f, s, at).await));
    let at_kreivo = Costs {
        tip: DEFAULT_MAX_TIP,
        ref_time: DEFAULT_MAX_REF_TIME,
        proof_size: DEFAULT_MAX_PROOF_SIZE,
        storage_deposit_limit: Some(DEFAULT_MAX_STORAGE_DEPOSIT_LIMIT),
    };
    assert!(is_signed(&mint(&f, s, at_kreivo).await));
    let signed = f.signatures().await;

    // One past each.
    assert_over_ceiling(
        payout(
            &f,
            s,
            Fees {
                max_fee: DEFAULT_MAX_FEE_PER_GAS + 1,
                ..standin
            },
        )
        .await,
        "max_fee_per_gas",
    );
    assert_over_ceiling(
        payout(
            &f,
            s,
            Fees {
                gas: DEFAULT_MAX_GAS + 1,
                ..standin
            },
        )
        .await,
        "gas",
    );
    assert_over_ceiling(
        payout(
            &f,
            s,
            Fees {
                max_fee: DEFAULT_MAX_FEE_PER_GAS,
                priority_fee: DEFAULT_MAX_PRIORITY_FEE_PER_GAS + 1,
                ..standin
            },
        )
        .await,
        "max_priority_fee_per_gas",
    );
    assert_over_ceiling(
        mint(
            &f,
            s,
            Costs {
                tip: 1,
                ..KREIVO_TODAY
            },
        )
        .await,
        "tip",
    );
    assert_over_ceiling(
        mint(
            &f,
            s,
            Costs {
                ref_time: DEFAULT_MAX_REF_TIME + 1,
                ..KREIVO_TODAY
            },
        )
        .await,
        "ref_time",
    );
    assert_over_ceiling(
        mint(
            &f,
            s,
            Costs {
                proof_size: DEFAULT_MAX_PROOF_SIZE + 1,
                ..KREIVO_TODAY
            },
        )
        .await,
        "proof_size",
    );
    assert_over_ceiling(
        mint(
            &f,
            s,
            Costs {
                storage_deposit_limit: Some(DEFAULT_MAX_STORAGE_DEPOSIT_LIMIT + 1),
                ..KREIVO_TODAY
            },
        )
        .await,
        "storage_deposit_limit",
    );
    // A call with no storage deposit limit at all is unbounded, and refused.
    assert_over_ceiling(
        mint(
            &f,
            s,
            Costs {
                storage_deposit_limit: None,
                ..KREIVO_TODAY
            },
        )
        .await,
        "storage deposit limit",
    );
    // A priority fee above the max fee (invalid on chain, never what the endpoint builds).
    assert_over_ceiling(
        payout(
            &f,
            s,
            Fees {
                max_fee: 10,
                priority_fee: 11,
                gas: 21_000,
            },
        )
        .await,
        "above max_fee_per_gas",
    );
    assert_eq!(
        f.signatures().await,
        signed,
        "nothing past a ceiling is signed"
    );
}

/// Ceilings the configuration declares replace the defaults: each one bounds its own field, at
/// the ceiling signed, one past refused.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ghsa_4m53_declared_ceilings_bound_each_field(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let f = Fixture::new(pool, connect).await;
    let mut json = config_json(&f.dir, my_uid(), TOKEN);
    json["networks"][0]["max_tip"] = "5".into();
    json["networks"][0]["max_ref_time"] = 2_000_000_000u64.into();
    json["networks"][0]["max_proof_size"] = 200_000u64.into();
    json["networks"][0]["max_storage_deposit_limit"] = "20000000000".into();
    json["networks"][1]["max_fee_per_gas"] = "1000".into();
    json["networks"][1]["max_priority_fee_per_gas"] = "100".into();
    json["networks"][1]["max_gas"] = 300_000u64.into();
    let config = Config::parse(json.to_string().as_bytes()).unwrap();
    let (signer, _log, policy) = Fixture::start(&config, &f.connect).await;
    let ceilings = &policy.network("polygon-test").unwrap().ceilings;
    assert_eq!(ceilings.max_fee_per_gas, Some(1000));
    assert_eq!(ceilings.max_priority_fee_per_gas, Some(100));
    assert_eq!(ceilings.max_gas, Some(300_000));
    // An EVM network has no Kreivo ceilings, and the other way round.
    assert_eq!(ceilings.max_tip, None);
    assert_eq!(
        policy.network("kreivo-test").unwrap().ceilings.max_gas,
        None
    );
    let s = &signer;

    let at = Fees {
        max_fee: 1000,
        priority_fee: 100,
        gas: 300_000,
    };
    assert!(is_signed(&payout(&f, s, at).await));
    let at_kreivo = Costs {
        tip: 5,
        ref_time: 2_000_000_000,
        proof_size: 200_000,
        storage_deposit_limit: Some(20_000_000_000),
    };
    assert!(is_signed(&mint(&f, s, at_kreivo).await));
    let signed = f.signatures().await;

    assert_over_ceiling(
        payout(
            &f,
            s,
            Fees {
                max_fee: 1001,
                ..at
            },
        )
        .await,
        "max_fee_per_gas",
    );
    assert_over_ceiling(
        payout(
            &f,
            s,
            Fees {
                priority_fee: 101,
                ..at
            },
        )
        .await,
        "max_priority_fee_per_gas",
    );
    assert_over_ceiling(payout(&f, s, Fees { gas: 300_001, ..at }).await, "gas");
    assert_over_ceiling(
        mint(
            &f,
            s,
            Costs {
                tip: 6,
                ..at_kreivo
            },
        )
        .await,
        "tip",
    );
    assert_over_ceiling(
        mint(
            &f,
            s,
            Costs {
                ref_time: 2_000_000_001,
                ..at_kreivo
            },
        )
        .await,
        "ref_time",
    );
    assert_over_ceiling(
        mint(
            &f,
            s,
            Costs {
                proof_size: 200_001,
                ..at_kreivo
            },
        )
        .await,
        "proof_size",
    );
    assert_over_ceiling(
        mint(
            &f,
            s,
            Costs {
                storage_deposit_limit: Some(20_000_000_001),
                ..at_kreivo
            },
        )
        .await,
        "storage_deposit_limit",
    );
    assert_eq!(
        f.signatures().await,
        signed,
        "nothing past a ceiling is signed"
    );
}

/// A recorded signature is returned as it was, even when the ceilings are lowered afterwards: the
/// replay answers before the ceiling check (`AC-D2.1`, unchanged by the fix), while a new intent
/// of the same kind meets the lowered ceiling and is refused.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ghsa_4m53_a_recorded_signature_is_replayed_after_a_ceiling_is_lowered(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let f = Fixture::new(pool, connect).await;
    let id = f.intent("polygon-test", "payout", None, "1", None).await;
    let Outcome::Signed(first) = f.signer.sign(id).await else {
        panic!("the fixture's payout is signed under the default ceilings");
    };
    assert!(!first.replayed);

    // The same signer data, restarted with a gas ceiling below the payout's gas.
    let mut json = config_json(&f.dir, my_uid(), TOKEN);
    json["networks"][1]["max_gas"] = 1u64.into();
    let config = Config::parse(json.to_string().as_bytes()).unwrap();
    let (lowered, _log, policy) = Fixture::start(&config, &f.connect).await;
    assert_eq!(
        policy.network("polygon-test").unwrap().ceilings.max_gas,
        Some(1)
    );
    let signed = f.signatures().await;

    let Outcome::Signed(again) = lowered.sign(id).await else {
        panic!("the recorded signature is returned after the ceiling is lowered");
    };
    assert!(again.replayed);
    assert_eq!(f.signatures().await, signed, "nothing new is signed");
    // The ceiling is live: a new intent past it is refused.
    let fresh = f.intent("polygon-test", "payout", None, "1", None).await;
    assert_over_ceiling(lowered.sign(fresh).await, "gas");
}

/// The fixture's test keys, presented as a production signing service's: how a test reaches the
/// start-up checks of a production configuration without a production key.
struct AsProduction(FileBackend);

impl SigningEngine for AsProduction {
    fn kind(&self) -> EngineKind {
        EngineKind::SigningService
    }
    fn name(&self) -> &'static str {
        "test keys presented as production"
    }
    fn environment(&self) -> Environment {
        Environment::Production
    }
    fn key_ids(&self) -> Vec<String> {
        self.0.key_ids()
    }
    fn scheme(&self, id: &str) -> Result<Scheme, KeyError> {
        self.0.scheme(id)
    }
    fn public_key(&self, id: &str) -> Result<Vec<u8>, KeyError> {
        self.0.public_key(id)
    }
    async fn sign_prepared(
        &self,
        id: &str,
        scheme: Scheme,
        input: Signable<'_>,
    ) -> Result<Vec<u8>, KeyError> {
        self.0.sign_prepared(id, scheme, input).await
    }
}

/// The fixture's configuration with its networks made production and every ceiling declared.
fn production_config(f: &Fixture) -> serde_json::Value {
    let mut json = config_json(&f.dir, my_uid(), TOKEN);
    for n in json["networks"].as_array_mut().unwrap() {
        n["environment"] = "production".into();
    }
    json["networks"][0]["max_tip"] = "0".into();
    json["networks"][0]["max_ref_time"] = DEFAULT_MAX_REF_TIME.into();
    json["networks"][0]["max_proof_size"] = DEFAULT_MAX_PROOF_SIZE.into();
    json["networks"][0]["max_storage_deposit_limit"] =
        DEFAULT_MAX_STORAGE_DEPOSIT_LIMIT.to_string().into();
    json["networks"][1]["max_fee_per_gas"] = DEFAULT_MAX_FEE_PER_GAS.to_string().into();
    json["networks"][1]["max_priority_fee_per_gas"] =
        DEFAULT_MAX_PRIORITY_FEE_PER_GAS.to_string().into();
    json["networks"][1]["max_gas"] = DEFAULT_MAX_GAS.into();
    json
}

/// A production network whose key signs a payout or a mint must declare every ceiling: one left
/// out fails closed at start-up, naming it, and nothing takes a default. A ceiling declared where it
/// does not apply, of zero where nothing costs zero, or not a decimal count, is refused too.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn ghsa_4m53_a_production_network_without_its_ceilings_refuses_to_start(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let f = Fixture::new(pool, connect).await;
    let backend = AsProduction(f.backend());
    let policy = |edit: &dyn Fn(&mut serde_json::Value)| {
        let mut json = production_config(&f);
        edit(&mut json);
        Config::parse(json.to_string().as_bytes()).and_then(|c| c.policy(&backend))
    };

    // Every ceiling declared: it starts, with exactly what was declared.
    let ok = policy(&|_| {}).unwrap();
    assert_eq!(ok.network("kreivo-test").unwrap().ceilings.max_tip, Some(0));

    // Each one left out, alone, refuses start-up and is named; no default stands in.
    for (network, field) in [
        (1, "max_fee_per_gas"),
        (1, "max_priority_fee_per_gas"),
        (1, "max_gas"),
        (0, "max_tip"),
        (0, "max_ref_time"),
        (0, "max_proof_size"),
        (0, "max_storage_deposit_limit"),
    ] {
        let err = policy(&|j| {
            j["networks"][network]
                .as_object_mut()
                .unwrap()
                .remove(field);
        })
        .unwrap_err();
        assert!(
            err.0.contains(field) && err.0.contains("production"),
            "{field}: {err}"
        );
    }
    // All of them left out, as a configuration written before the ceilings existed.
    let err = policy(&|j| {
        for n in j["networks"].as_array_mut().unwrap() {
            let n = n.as_object_mut().unwrap();
            for field in [
                "max_fee_per_gas",
                "max_priority_fee_per_gas",
                "max_gas",
                "max_tip",
                "max_ref_time",
                "max_proof_size",
                "max_storage_deposit_limit",
            ] {
                n.remove(field);
            }
        }
    })
    .unwrap_err();
    assert!(err.0.contains("fee ceilings"), "{err}");
    // A production network whose key signs neither a payout nor a mint needs none: the fixture's
    // third network, `kreivo`, binds no key and declares none.
    assert!(ok.network("kreivo").unwrap().ceilings.max_tip.is_none());

    // Declared where it does not apply.
    let err = policy(&|j| j["networks"][0]["max_gas"] = 1.into()).unwrap_err();
    assert!(err.0.contains("EVM"), "{err}");
    let err = policy(&|j| j["networks"][1]["max_tip"] = "1".into()).unwrap_err();
    assert!(err.0.contains("issuing"), "{err}");
    // Zero where nothing costs zero, and not a decimal count.
    for (network, field, value) in [
        (1, "max_fee_per_gas", serde_json::json!("0")),
        // The endpoint floors the tip, so a zero priority ceiling would refuse every payout.
        (1, "max_priority_fee_per_gas", serde_json::json!("0")),
        (1, "max_gas", serde_json::json!(0)),
        (0, "max_ref_time", serde_json::json!(0)),
        (0, "max_proof_size", serde_json::json!(0)),
    ] {
        let err = policy(&|j| j["networks"][network][field] = value.clone()).unwrap_err();
        assert!(
            err.0.contains(field) && err.0.contains("zero"),
            "{field}: {err}"
        );
    }
    let err = policy(&|j| j["networks"][1]["max_fee_per_gas"] = "1e9".into()).unwrap_err();
    assert!(err.0.contains("max_fee_per_gas"), "{err}");
    let err = policy(&|j| j["networks"][0]["max_storage_deposit_limit"] = "-1".into()).unwrap_err();
    assert!(err.0.contains("max_storage_deposit_limit"), "{err}");
    // A tip ceiling of zero is the endpoint's own, and accepted.
    assert!(policy(&|j| j["networks"][0]["max_tip"] = "0".into()).is_ok());
}

/// The central signer's published configuration, all production, declares every ceiling it
/// needs, at the defaults.
#[test]
fn ghsa_4m53_the_central_fixture_declares_its_ceilings() {
    let config = Config::parse(include_bytes!("../fixtures/signer-central.json")).unwrap();
    let get = |id: &str| config.networks.iter().find(|n| n.id == id).unwrap();
    let polygon = get("polygon");
    assert_eq!(polygon.max_fee_per_gas.as_deref(), Some("3000000000000"));
    assert_eq!(
        polygon.max_priority_fee_per_gas.as_deref(),
        Some("3000000000000")
    );
    assert_eq!(polygon.max_gas, Some(DEFAULT_MAX_GAS));
    let kreivo = get("kreivo");
    assert_eq!(kreivo.max_tip.as_deref(), Some("0"));
    assert_eq!(kreivo.max_ref_time, Some(DEFAULT_MAX_REF_TIME));
    assert_eq!(kreivo.max_proof_size, Some(DEFAULT_MAX_PROOF_SIZE));
    assert_eq!(
        kreivo.max_storage_deposit_limit.as_deref(),
        Some(DEFAULT_MAX_STORAGE_DEPOSIT_LIMIT.to_string().as_str())
    );
}
