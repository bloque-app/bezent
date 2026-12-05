// Copyright (c) 2026 Pagos Cube LLC
// SPDX-License-Identifier: GPL-3.0-or-later
//! A provider that accepts the connection and never answers is an error, not a stall: alloy's
//! client sets no timeout of its own, so `rpc::Http` sets one (`rpc::REQUEST_TIMEOUT`). A hung
//! call would otherwise hold the follower's head and the reserve path for good.

use std::net::TcpListener;
use std::time::{Duration, Instant};

use bezent_evm_endpoint::rpc::{Http, REQUEST_TIMEOUT, Rpc};

/// An address that accepts every connection and reads nothing, answers nothing, closes nothing.
fn silent_provider() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for stream in listener.incoming().flatten() {
            held.push(stream);
        }
    });
    url
}

#[tokio::test]
async fn a_provider_that_never_answers_is_an_error_within_the_timeout() {
    let provider = Http::with_timeout("silent", &silent_provider(), Duration::from_millis(300))
        .expect("a valid URL");
    let started = Instant::now();
    // The outer bound is the test's own: without a timeout in the client, this is what fails.
    let answer = tokio::time::timeout(Duration::from_secs(10), provider.chain_id())
        .await
        .expect("the client's own timeout ended the request: it is not left waiting");
    let error = answer.expect_err("a silent provider gives no chain id");
    assert!(
        error.to_string().starts_with("silent: eth_chainId:"),
        "{error}"
    );
    assert!(
        error.to_string().contains("the request timed out"),
        "a hang is told from a reset or a refusal: {error}"
    );
    // Not before the bound: a connection that simply died would also be an error.
    let elapsed = started.elapsed();
    assert!(elapsed >= Duration::from_millis(280), "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
}

#[tokio::test]
async fn a_refused_connection_is_not_called_a_timeout() {
    // Bind and drop: the port is closed, so the connection is refused at once.
    let url = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", listener.local_addr().unwrap())
    };
    let provider = Http::with_timeout("closed", &url, Duration::from_secs(5)).unwrap();
    let error = provider.chain_id().await.expect_err("nothing listens");
    assert!(error.to_string().contains("transport error"), "{error}");
    assert!(!error.to_string().contains("timed out"), "{error}");
    assert!(!error.to_string().contains("127.0.0.1"), "{error}");
    // GHSA-36gm-47hq-pfx7: a failed connection is told from every other failure, because only it
    // (and a rate limit) is never read again in halves by the follower.
    assert!(
        error
            .to_string()
            .contains(bezent_evm_endpoint::rpc::CONNECTION_FAILED),
        "{error}"
    );
    assert!(bezent_evm_endpoint::observe::size_cannot_help(
        &error.to_string()
    ));
}

#[test]
fn an_unresolvable_name_is_a_failed_connection() {
    // `.invalid` never resolves (RFC 6761): a DNS failure is a failed connection, never halved.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let provider = Http::with_timeout(
        "nowhere",
        "http://bezent-provider.invalid",
        Duration::from_secs(10),
    )
    .unwrap();
    let error = runtime
        .block_on(provider.chain_id())
        .expect_err("no such host");
    assert!(
        error
            .to_string()
            .contains(bezent_evm_endpoint::rpc::CONNECTION_FAILED),
        "{error}"
    );
    assert!(!error.to_string().contains("invalid"), "{error}");
}

#[test]
fn the_default_provider_is_bound_to_thirty_seconds() {
    assert_eq!(REQUEST_TIMEOUT, Duration::from_secs(30));
    let provider = Http::new("default", "http://127.0.0.1:1").unwrap();
    assert_eq!(provider.timeout(), REQUEST_TIMEOUT);
}
