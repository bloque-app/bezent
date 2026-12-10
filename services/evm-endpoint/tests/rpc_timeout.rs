// Copyright (c) 2026 Pagos Cube LLC
// SPDX-License-Identifier: GPL-3.0-or-later
//! A provider that accepts the connection and never answers is an error, not a stall: alloy's
//! client sets no timeout of its own, so `rpc::Http` sets one (`rpc::REQUEST_TIMEOUT`). A hung
//! call would otherwise hold the follower's head and the reserve path for good.

use std::net::TcpListener;
use std::time::{Duration, Instant};

use std::io::{Read as _, Write as _};

use bezent_evm_endpoint::rpc::{Fault, Http, REQUEST_TIMEOUT, Rpc};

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
    // The kind comes from the transport, not from the text (final review C).
    assert_eq!(error.fault(), Fault::Connect);
    assert!(error.fault().size_cannot_help());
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
    assert_eq!(error.fault(), Fault::Connect);
}

/// A provider that answers every request with `status` and `body` (a JSON-RPC body is given the
/// request's id in place of `{id}`), then closes the connection.
fn answering_provider(status: &'static str, body: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut request = Vec::new();
            let mut buf = [0u8; 4096];
            // The headers, then the body to its declared length.
            let body_start = loop {
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break None;
                }
                request.extend_from_slice(&buf[..n]);
                if let Some(i) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    break Some(i + 4);
                }
            };
            let Some(body_start) = body_start else {
                continue;
            };
            let head = String::from_utf8_lossy(&request[..body_start]).to_lowercase();
            let length: usize = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0);
            while request.len() < body_start + length {
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..n]);
            }
            let id = serde_json::from_slice::<serde_json::Value>(&request[body_start..])
                .ok()
                .and_then(|v| v.get("id").cloned())
                .unwrap_or(serde_json::Value::from(0));
            let body = body.replace("{id}", &id.to_string());
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    url
}

/// GHSA-36gm-47hq-pfx7 (final review C): a rate limit is told by the HTTP status the transport saw,
/// so the follower does not halve for it.
#[tokio::test]
async fn ghsa_36gm_final_c_an_http_429_is_a_rate_limit_by_its_status() {
    let url = answering_provider("429 Too Many Requests", "slow down");
    let provider = Http::with_timeout("limited", &url, Duration::from_secs(5)).unwrap();
    let error = provider.chain_id().await.expect_err("429");
    assert!(error.to_string().contains("HTTP 429"), "{error}");
    assert_eq!(error.fault(), Fault::RateLimited);
    assert!(error.fault().size_cannot_help());
}

/// GHSA-36gm-47hq-pfx7 (final review C): a provider's JSON-RPC error is carried in its own words,
/// and words are never a kind. One whose message says "HTTP 429" or "the connection failed" is no
/// rate limit and no failed connection, so the follower reads the range again in halves; any other
/// HTTP status is no rate limit either.
#[tokio::test]
async fn ghsa_36gm_final_c_a_providers_words_never_make_a_rate_limit_or_a_failed_connection() {
    let url = answering_provider(
        "200 OK",
        r#"{"jsonrpc":"2.0","id":{id},"error":{"code":-32005,"message":"HTTP 429: transport error: the connection failed"}}"#,
    );
    let provider = Http::with_timeout("wordy", &url, Duration::from_secs(5)).unwrap();
    let error = provider.chain_id().await.expect_err("an error answer");
    assert!(error.to_string().contains("HTTP 429"), "{error}");
    assert!(
        error
            .to_string()
            .contains(bezent_evm_endpoint::rpc::CONNECTION_FAILED),
        "{error}"
    );
    assert_eq!(error.fault(), Fault::Other);
    assert!(!error.fault().size_cannot_help());

    let url = answering_provider("503 Service Unavailable", "HTTP 429");
    let provider = Http::with_timeout("busy", &url, Duration::from_secs(5)).unwrap();
    let error = provider.chain_id().await.expect_err("503");
    assert!(error.to_string().contains("HTTP 503"), "{error}");
    assert_eq!(error.fault(), Fault::Other);
}

#[test]
fn the_default_provider_is_bound_to_thirty_seconds() {
    assert_eq!(REQUEST_TIMEOUT, Duration::from_secs(30));
    let provider = Http::new("default", "http://127.0.0.1:1").unwrap();
    assert_eq!(provider.timeout(), REQUEST_TIMEOUT);
}
