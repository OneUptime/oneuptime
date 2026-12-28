//! Many senders at once on a disk that takes 50 ms for a sync, as a hard disk or a network volume
//! under load does: they share the syncs, and the server's other requests do not wait for the
//! disk with them.

use super::otlp_http_grpc::{sample_logs_pb, TestHarness};
use axum::body::Body;
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use hyper::client::conn::http1::{handshake, SendRequest};
use hyper_util::rt::TokioIo;
use ou_db_ch::testing::wal_synced_with;
use ou_db_ch::WalConfig;
use ou_runtime::{build_runtime_router, RuntimeState};
use ou_telemetry::otlp_http::build_otlp_http_router;
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Builder;
use tokio::task::JoinSet;

type AnyError = Box<dyn std::error::Error + Send + Sync>;

const SYNC: Duration = Duration::from_millis(50);
const SENDERS: u32 = 50;
const SENT_FOR: Duration = Duration::from_secs(3);
/// One sync for each batch would be 20 batches a second.
const LEAST_BATCHES_A_SECOND: f64 = 200.0;

/// A connection of its own to the server.
async fn connection(server: SocketAddr) -> Result<SendRequest<Body>, AnyError> {
    let stream = TcpStream::connect(server).await?;
    let (requests, connection) = handshake(TokioIo::new(stream)).await?;
    tokio::spawn(connection);
    Ok(requests)
}

async fn answer(
    connection: &mut SendRequest<Body>,
    request: Request<Body>,
) -> Result<StatusCode, AnyError> {
    connection.ready().await?;
    let response = connection.send_request(request).await?;
    let status = response.status();
    response.into_body().collect().await?;
    Ok(status)
}

/// Sends batch after batch until `end`, each once the one before it is answered.
async fn send_batches(server: SocketAddr, end: Instant) -> Result<u32, AnyError> {
    let mut connection = connection(server).await?;
    let mut accepted = 0;
    while Instant::now() < end {
        let batch = Request::builder()
            .method(Method::POST)
            .uri("/otlp/v1/logs")
            .header("host", "oneuptime.example.com")
            .header("x-oneuptime-token", "srv-token")
            .header("content-type", "application/x-protobuf")
            .body(Body::from(sample_logs_pb()))?;
        assert_eq!(answer(&mut connection, batch).await?, StatusCode::OK);
        accepted += 1;
    }
    Ok(accepted)
}

/// How long the health check took each time it was asked until `end`.
async fn health_checks(server: SocketAddr, end: Instant) -> Result<Vec<Duration>, AnyError> {
    let mut connection = connection(server).await?;
    let mut took = Vec::new();
    while Instant::now() < end {
        let asked = Request::builder()
            .uri("/status/live")
            .header("host", "oneuptime.example.com")
            .body(Body::empty())?;
        let at = Instant::now();
        assert_eq!(answer(&mut connection, asked).await?, StatusCode::OK);
        took.push(at.elapsed());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    took.sort();
    Ok(took)
}

#[test]
fn fifty_senders_share_the_syncs_of_a_slow_disk_and_the_health_check_does_not_wait_for_it(
) -> Result<(), AnyError> {
    let dir = tempfile::tempdir()?;
    let config = WalBatcherConfig::new(WalConfig::new(dir.path().join("wal")));
    let syncs = Arc::new(AtomicU32::new(0));
    let counted = Arc::clone(&syncs);
    let wal = wal_synced_with(config.wal.clone(), move |_| {
        std::thread::sleep(SYNC);
        counted.fetch_add(1, Ordering::SeqCst);
        Ok(())
    })?;
    let h = TestHarness::with_wal(dir, Arc::new(WalBatchWriter::with_wal(config, wal)));
    let state = RuntimeState::new("app", "OneUptime", "1.0.0", "abc");
    state.gate().open();
    let router = build_runtime_router(state, build_otlp_http_router(Arc::clone(&h.service)));

    // The server on two threads, as on a machine with two CPUs; those who ask on others.
    let server = Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let listener = server.block_on(TcpListener::bind("127.0.0.1:0"))?;
    let address = listener.local_addr()?;
    server.spawn(async move { axum::serve(listener, router).await });

    let asking = Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let (accepted, health) = asking.block_on(async {
        let end = Instant::now() + SENT_FOR;
        let mut senders = JoinSet::new();
        for _ in 0..SENDERS {
            senders.spawn(send_batches(address, end));
        }
        let health = health_checks(address, end).await?;
        let mut accepted = 0;
        while let Some(sent) = senders.join_next().await {
            accepted += sent??;
        }
        Ok::<_, AnyError>((accepted, health))
    })?;

    let a_second = f64::from(accepted) / SENT_FOR.as_secs_f64();
    let syncs = syncs.load(Ordering::SeqCst);
    assert!(
        a_second >= LEAST_BATCHES_A_SECOND && syncs < accepted / 5,
        "{a_second:.0} batches a second, {syncs} syncs for {accepted} batches"
    );
    let middle = health
        .get(health.len() / 2)
        .ok_or("no health check was answered")?;
    assert!(
        *middle < Duration::from_millis(20),
        "the health check took {middle:?}, at most {:?}",
        health.last()
    );
    Ok(())
}
