// Copyright (c) 2026 Pagos Cube LLC
// SPDX-License-Identifier: GPL-3.0-or-later
//! T-002-01: the service starts against the store, answers, and shuts down gracefully; the
//! committed OpenAPI document is the one the code generates.

mod common;

use bezent_ingress::{App, Limits, run};
use common::*;
use sqlx::PgPool;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn t_002_01_the_service_starts_against_the_store_and_shuts_down_gracefully(pool: PgPool) {
    seed(&pool).await;
    let app = App::new(
        service_pool(&pool).await,
        Limits {
            max_in_flight: 4,
            log_page: 10,
        },
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(run(listener, app, async {
        let _ = stopped.await;
    }));

    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(b"GET /health HTTP/1.1\r\nHost: ingress\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(response.contains("\"status\":\"ok\""), "{response}");

    stop.send(()).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), server)
        .await
        .expect("the service stops")
        .unwrap()
        .expect("it stops cleanly");
}

/// #46: the ingress connects only as its own login, a member of `bezent_ingress` and of nothing
/// else; the webhook dispatcher's login, or a login holding a privilege of its own, is refused
/// before it serves.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn issue_46_the_ingress_starts_only_on_its_own_login(pool: PgPool) {
    seed(&pool).await;
    ingress_pool(&pool).await.close().await;
    dispatcher_pool(&pool).await.close().await;
    let o = pool.connect_options();
    let config = |role: &str| -> bezent_ingress::Config {
        let url = format!(
            "postgres://ingress_tests_{role}:{LOGIN_PASSWORD}@{}:{}/{}",
            o.get_host(),
            o.get_port(),
            o.get_database().unwrap()
        );
        toml::from_str(&format!(
            "listen = \"127.0.0.1:0\"\ndatabase_url = \"{url}\"\nmax_connections = 2\n"
        ))
        .unwrap()
    };
    let ingress = bezent_ingress::connect(&config(bezent_store::INGRESS_ROLE))
        .await
        .expect("the ingress's own login");
    ingress.close().await;
    let err = bezent_ingress::connect(&config(bezent_store::WEBHOOKS_ROLE))
        .await
        .expect_err("the dispatcher's login was accepted");
    assert!(
        err.contains("#46") && err.contains("bezent_ingress"),
        "{err}"
    );
    // A grant of its own, on this database only.
    exec(
        &pool,
        "GRANT SELECT ON signatures TO ingress_tests_bezent_ingress",
    )
    .await;
    let err = bezent_ingress::connect(&config(bezent_store::INGRESS_ROLE))
        .await
        .expect_err("a login with a grant of its own was accepted");
    assert!(err.contains("signatures"), "{err}");
}

#[test]
fn t_002_01_the_committed_openapi_document_is_generated_from_the_code() {
    let committed = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/openapi.json"))
        .expect("services/ingress/openapi.json is committed");
    assert!(
        committed == bezent_ingress::openapi::document(),
        "services/ingress/openapi.json is stale: regenerate it with \
         `cargo run -p bezent-ingress -- openapi > services/ingress/openapi.json`"
    );
}

/// Issue #166: the request surface's listener is bounded like the public one: a head that never
/// finishes is closed after the header-read timeout, and a connection beyond the bound is answered
/// `ERR-Overloaded` and closed.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn issue_166_the_request_listener_bounds_slow_heads_and_connections(pool: PgPool) {
    use std::time::Duration;
    seed(&pool).await;
    let app = App::new(
        service_pool(&pool).await,
        Limits {
            max_in_flight: 4,
            log_page: 10,
        },
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let bounds = bezent_ingress::public::ListenerBounds {
        header_read_timeout: Duration::from_millis(300),
        idle_timeout: Duration::from_secs(60),
        connection_timeout: Duration::from_secs(30),
        max_connections: 2,
    };
    let router = bezent_ingress::router_with(app, Duration::from_secs(5));
    let server = tokio::spawn(bezent_ingress::public::serve(
        listener, router, bounds, stopped,
    ));

    // A head that never finishes is closed, not held.
    let mut slow = TcpStream::connect(address).await.unwrap();
    slow.write_all(b"GET /health HTTP/1.1\r\nhost: x\r\n")
        .await
        .unwrap();
    let mut rest = String::new();
    let started = std::time::Instant::now();
    let _ = tokio::time::timeout(Duration::from_secs(10), slow.read_to_string(&mut rest)).await;
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the head was held"
    );

    // Two connections held open fill the bound; a third is refused.
    let mut held = Vec::new();
    for _ in 0..2 {
        let mut c = TcpStream::connect(address).await.unwrap();
        c.write_all(b"GET /health HTTP/1.1\r\nhost: x\r\n\r\n")
            .await
            .unwrap();
        let mut buffer = [0u8; 1024];
        let n = c.read(&mut buffer).await.unwrap();
        assert!(buffer[..n].starts_with(b"HTTP/1.1 200"));
        held.push(c);
    }
    let mut third = TcpStream::connect(address).await.unwrap();
    third
        .write_all(b"GET /health HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut got = String::new();
    let _ = tokio::time::timeout(Duration::from_secs(10), third.read_to_string(&mut got)).await;
    assert!(got.starts_with("HTTP/1.1 503"), "{got}");

    drop(held);
    stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(10), server)
        .await
        .expect("the listener stops")
        .unwrap()
        .unwrap();
}

/// Issue #166, through the real entry point: `serve` itself puts the configured bounds on the
/// request surface's listener (not `public::serve` handed bounds by the test, and not a plain
/// `axum::serve`) and the configured request timeout on its router. A request whose handler is held
/// up by the store is answered `ERR-Overloaded` at `request_timeout_ms`, a head that never finishes
/// is closed at `header_read_timeout_ms`, and a connection beyond `max_http_connections` is refused.
#[sqlx::test(migrator = "bezent_store::MIGRATOR")]
async fn issue_166_serve_bounds_its_listener_and_its_requests_from_the_configuration(pool: PgPool) {
    use std::time::{Duration, Instant};
    seed(&pool).await;
    ingress_pool(&pool).await.close().await;
    let o = pool.connect_options();
    // A free port: `serve` binds the address it is given, and the test needs to know it.
    let address = {
        let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
        probe.local_addr().unwrap()
    };
    let url = format!(
        "postgres://ingress_tests_{}:{LOGIN_PASSWORD}@{}:{}/{}",
        bezent_store::INGRESS_ROLE,
        o.get_host(),
        o.get_port(),
        o.get_database().unwrap()
    );
    let config: bezent_ingress::Config = toml::from_str(&format!(
        "listen = \"{address}\"\ndatabase_url = \"{url}\"\nmax_connections = 4\n\
         request_timeout_ms = 400\nheader_read_timeout_ms = 400\nmax_http_connections = 2\n"
    ))
    .unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(bezent_ingress::serve(config, async {
        let _ = stopped.await;
    }));
    let mut up = false;
    for _ in 0..100 {
        if TcpStream::connect(address).await.is_ok() {
            up = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(up, "serve never listened on {address}");

    // The request timeout: a read the store holds up (the table is locked, and the statement bound
    // is 30 s) is answered `ERR-Overloaded` at the configured 400 ms, not when the store lets go.
    let mut lock = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE routes IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    let mut stream = TcpStream::connect(address).await.unwrap();
    let request = format!(
        "GET /v0/routes HTTP/1.1\r\nhost: x\r\nauthorization: Bearer {ALPHA}\r\n\
         connection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    let started = Instant::now();
    let _ = tokio::time::timeout(Duration::from_secs(10), stream.read_to_string(&mut answer)).await;
    let took = started.elapsed();
    lock.rollback().await.unwrap();
    assert!(answer.starts_with("HTTP/1.1 503"), "{answer}");
    assert!(answer.contains("ERR-Overloaded"), "{answer}");
    assert!(
        took < Duration::from_secs(5),
        "the request was held {took:?}"
    );

    // The header-read bound: a head that never finishes is closed at the configured 400 ms.
    let mut slow = TcpStream::connect(address).await.unwrap();
    slow.write_all(b"GET /health HTTP/1.1\r\nhost: x\r\n")
        .await
        .unwrap();
    let mut rest = String::new();
    let started = Instant::now();
    let closed = tokio::time::timeout(Duration::from_secs(5), slow.read_to_string(&mut rest)).await;
    assert!(
        closed.is_ok(),
        "the head was held past the configured bound"
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "the head was held"
    );

    // The connection bound: two held open, a third is answered `ERR-Overloaded` and closed.
    let mut held = Vec::new();
    for _ in 0..2 {
        let mut c = TcpStream::connect(address).await.unwrap();
        c.write_all(b"GET /health HTTP/1.1\r\nhost: x\r\n\r\n")
            .await
            .unwrap();
        let mut buffer = [0u8; 1024];
        let n = c.read(&mut buffer).await.unwrap();
        assert!(buffer[..n].starts_with(b"HTTP/1.1 200"));
        held.push(c);
    }
    let mut third = TcpStream::connect(address).await.unwrap();
    third
        .write_all(b"GET /health HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut got = String::new();
    let _ = tokio::time::timeout(Duration::from_secs(10), third.read_to_string(&mut got)).await;
    assert!(got.starts_with("HTTP/1.1 503"), "{got}");

    drop(held);
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(15), server)
        .await
        .expect("serve stops")
        .unwrap()
        .expect("it stops cleanly");
}
