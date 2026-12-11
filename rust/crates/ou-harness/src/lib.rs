//! Standalone Rust E2E, contract, DB-upgrade fixture, isolated HTTP test target
//! (`TestTargetServer`), and latency/RSS benchmark harness (`ou-harness`, Phase 0.6).

use axum::{
    extract::Path,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{any, get},
    Json, Router,
};
use ou_db_ch::{IngestBuffer, LocalDiskWal, WalConfig, WalRecord};
use ou_db_pg::{run_schema_migrations, PgError, SchemaMigrationReport};
use ou_runtime::read_process_rss_bytes;
use ou_wire::{deserialize_value, serialize_value};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::net::SocketAddr;
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

/// Percentile latency summary computed from microsecond samples.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LatencyStats {
    /// Total sample count.
    pub iterations: usize,
    /// Median latency in microseconds.
    pub p50_us: u64,
    /// 95th percentile latency in microseconds.
    pub p95_us: u64,
    /// 99th percentile latency in microseconds.
    pub p99_us: u64,
    /// Maximum latency in microseconds.
    pub max_us: u64,
}

impl LatencyStats {
    /// Computes percentile statistics from unsorted microsecond durations.
    pub fn from_samples_us(mut samples: Vec<u64>) -> Self {
        if samples.is_empty() {
            return Self {
                iterations: 0,
                p50_us: 0,
                p95_us: 0,
                p99_us: 0,
                max_us: 0,
            };
        }
        samples.sort_unstable();
        let n = samples.len();
        let at = |pct: usize| -> u64 {
            let idx = ((n.saturating_sub(1)) * pct) / 100;
            samples[idx]
        };
        Self {
            iterations: n,
            p50_us: at(50),
            p95_us: at(95),
            p99_us: at(99),
            max_us: samples[n - 1],
        }
    }
}

/// Repeatable benchmark & RSS footprint report emitted for milestone PRs.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchmarkReport {
    /// Human-readable benchmark name.
    pub name: String,
    /// Computed latency percentiles.
    pub latency: LatencyStats,
    /// Throughput in operations per second.
    pub ops_per_sec: f64,
    /// Process resident set size in bytes at completion.
    pub rss_bytes: u64,
}

impl BenchmarkReport {
    /// Renders a Markdown summary row for milestone PR reports.
    pub fn to_markdown_row(&self) -> String {
        let rss_mb = (self.rss_bytes as f64) / (1024.0 * 1024.0);
        format!(
            "| {} | {} | {} us | {} us | {:.0} ops/s | {:.1} MiB |",
            self.name,
            self.latency.iterations,
            self.latency.p50_us,
            self.latency.p99_us,
            self.ops_per_sec,
            rss_mb
        )
    }
}

fn to_string_err<E: std::fmt::Display>(err: E) -> String {
    err.to_string()
}

/// Benchmarks `ou-wire` serialize/deserialize round-trip over `iterations`.
pub fn benchmark_wire_codec(iterations: usize) -> Result<BenchmarkReport, String> {
    let payload: Value = json!({
        "projectId": { "_type": "ObjectID", "value": "11111111-1111-4111-8111-111111111111" },
        "createdAt": { "_type": "DateTime", "value": "2026-01-15T12:30:45.123Z" },
        "status": { "_type": "EqualTo", "value": "Investigating" },
        "groups": {
            "_type": "FilterGroups",
            "match": "AnyOf",
            "groups": [{ "severity": { "_type": "EqualTo", "value": "Critical" } }]
        }
    });
    let mut samples = Vec::with_capacity(iterations);
    let total_start = Instant::now();
    for _ in 0..iterations {
        let t0 = Instant::now();
        let decoded = deserialize_value(&payload, false).map_err(to_string_err)?;
        let reencoded = serialize_value(&decoded);
        debug_assert_eq!(reencoded, payload);
        samples.push(u64::try_from(t0.elapsed().as_micros()).unwrap_or(u64::MAX));
    }
    let elapsed_secs = total_start.elapsed().as_secs_f64().max(1e-6);
    Ok(BenchmarkReport {
        name: "ou-wire round-trip".to_string(),
        latency: LatencyStats::from_samples_us(samples),
        ops_per_sec: (iterations as f64) / elapsed_secs,
        rss_bytes: read_process_rss_bytes(),
    })
}

/// Benchmarks `ou-db-ch` bounded local-disk WAL append throughput in an isolated temp directory.
pub async fn benchmark_wal_ingest(
    iterations: usize,
    fsync_on_write: bool,
) -> Result<BenchmarkReport, String> {
    let dir = tempfile::tempdir().map_err(to_string_err)?;
    let mut cfg = WalConfig::new(dir.path().join("wal"));
    cfg.fsync_on_write = fsync_on_write;
    let wal = LocalDiskWal::open(cfg).map_err(to_string_err)?;
    let record = WalRecord {
        table: "LogItemV3".to_string(),
        payload: br#"{"projectId":"p1","severityText":"INFO","body":"benchmark log line"}"#
            .to_vec(),
    };

    let mut samples = Vec::with_capacity(iterations);
    let total_start = Instant::now();
    for _ in 0..iterations {
        let t0 = Instant::now();
        wal.append(&record).await.map_err(to_string_err)?;
        samples.push(u64::try_from(t0.elapsed().as_micros()).unwrap_or(u64::MAX));
    }
    let elapsed_secs = total_start.elapsed().as_secs_f64().max(1e-6);
    Ok(BenchmarkReport {
        name: "ou-db-ch WAL append".to_string(),
        latency: LatencyStats::from_samples_us(samples),
        ops_per_sec: (iterations as f64) / elapsed_secs,
        rss_bytes: read_process_rss_bytes(),
    })
}

/// Runs the automated DB upgrade fixture against `pool`, verifying clean baseline
/// application (empty DB) or clean skip (existing Node-era DB with `migrations` rows).
pub async fn verify_pg_upgrade_fixture(pool: &PgPool) -> Result<SchemaMigrationReport, PgError> {
    run_schema_migrations(pool, &[]).await
}

/// Lightweight isolated Rust HTTP test target fixture inside the harness
/// (replaces `packages/TestServer` for local probe/E2E contract testing).
#[derive(Debug)]
pub struct TestTargetServer {
    addr: SocketAddr,
    shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
    handle: JoinHandle<()>,
}

impl TestTargetServer {
    /// Spawns an isolated HTTP test server bound to `127.0.0.1:0`.
    pub async fn start() -> Result<Self, std::io::Error> {
        let router = Router::new()
            .route(
                "/health",
                get(|| async { (StatusCode::OK, Json(json!({ "status": "ok" }))) }),
            )
            .route(
                "/status/{code}",
                get(|Path(code): Path<u16>| async move {
                    let status = StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_REQUEST);
                    (status, Json(json!({ "status": status.as_u16() })))
                }),
            )
            .route(
                "/delay/{ms}",
                get(|Path(ms): Path<u64>| async move {
                    let capped = ms.min(5_000);
                    tokio::time::sleep(Duration::from_millis(capped)).await;
                    (StatusCode::OK, Json(json!({ "delayedMs": capped })))
                }),
            )
            .route(
                "/echo",
                any(|headers: HeaderMap, body: String| async move {
                    let header_count = headers.len();
                    (
                        StatusCode::OK,
                        Json(json!({ "body": body, "headerCount": header_count })),
                    )
                        .into_response()
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, router)
                .with_graceful_shutdown(async move {
                    let _ = shutdown_rx.await;
                })
                .await;
        });
        Ok(Self {
            addr,
            shutdown_tx: Some(shutdown_tx),
            handle,
        })
    }

    /// Returns the base URL (`http://127.0.0.1:<port>`).
    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Gracefully stops the background server task and awaits completion.
    pub async fn stop(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        let _ = self.handle.await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latency_stats_and_wire_benchmark_produce_valid_report(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let empty = LatencyStats::from_samples_us(vec![]);
        assert_eq!(empty.iterations, 0);
        assert_eq!(empty.p99_us, 0);

        let stats = LatencyStats::from_samples_us(vec![50, 10, 40, 20, 30]);
        assert_eq!(stats.iterations, 5);
        assert_eq!(stats.p50_us, 30);
        assert_eq!(stats.max_us, 50);

        let report = benchmark_wire_codec(100)?;
        assert_eq!(report.latency.iterations, 100);
        assert!(report.ops_per_sec > 0.0);
        let md = report.to_markdown_row();
        assert!(md.contains("ou-wire round-trip") && md.contains("MiB"));
        Ok(())
    }

    #[tokio::test]
    async fn wal_benchmark_and_test_target_server_work() -> Result<(), Box<dyn std::error::Error>> {
        let wal_report = benchmark_wal_ingest(50, false).await?;
        assert_eq!(wal_report.latency.iterations, 50);
        assert!(wal_report.ops_per_sec > 0.0);

        let target = TestTargetServer::start().await?;
        let _ = format!("{target:?}");
        let base = target.base_url();
        let client = reqwest::Client::new();

        let health = client.get(format!("{base}/health")).send().await?;
        assert_eq!(health.status(), StatusCode::OK);

        let teapot = client.get(format!("{base}/status/418")).send().await?;
        assert_eq!(teapot.status(), StatusCode::IM_A_TEAPOT);

        let bad_code = client.get(format!("{base}/status/9999")).send().await?;
        assert_eq!(bad_code.status(), StatusCode::BAD_REQUEST);

        let delayed = client.get(format!("{base}/delay/5")).send().await?;
        assert_eq!(delayed.status(), StatusCode::OK);

        let echoed = client
            .post(format!("{base}/echo"))
            .body("hello-probe")
            .send()
            .await?;
        assert_eq!(echoed.status(), StatusCode::OK);
        let echo_json: Value = echoed.json().await?;
        assert_eq!(echo_json["body"], "hello-probe");

        assert_eq!(to_string_err("sample"), "sample");
        target.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn pg_upgrade_fixture_when_env_configured() -> Result<(), Box<dyn std::error::Error>> {
        if let Ok(url) = std::env::var("OU_TEST_PG_URL") {
            let pool = sqlx::postgres::PgPoolOptions::new()
                .max_connections(2)
                .connect(&url)
                .await?;
            let rep = verify_pg_upgrade_fixture(&pool).await?;
            assert!(
                rep.baseline_applied || rep.baseline_skipped_existing_db || rep.applied.is_empty()
            );
        }
        Ok(())
    }
}
