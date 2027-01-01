use crate::logged::Logged;
use axum::body::Bytes;
use axum::extract::State;
use axum::routing::post;
use axum::Router;
use chrono::{DateTime, TimeZone, Utc};
use flate2::read::GzDecoder;
use fred::interfaces::KeysInterface;
use ou_admin::health_catalogue::HealthFinding;
use ou_admin::status_health::InstallationHealthLevel;
use ou_admin::telemetry_refusals::{
    read_telemetry_ingest_refusals, telemetry_refused_findings, TelemetryIngestRefusalsFleet,
    TelemetryRefusalsKeys, TELEMETRY_REFUSED_BUFFER, TELEMETRY_REFUSED_BUFFER_PROJECT,
};
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_config::setup::InstallKind;
use ou_config::EnvSource;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig, IngestBuffer, WalConfig};
use ou_runtime::app_metrics::telemetry_ingest::{
    FANIN_ACTIVE_INSERTS, FANIN_BUFFERED_ROWS, FANIN_PENDING_BYTES, REJECTED_COUNT,
};
use ou_telemetry::auth::{BudgetSignal, QueueShedder};
use ou_telemetry::exception::extract_exceptions_from_span;
use ou_telemetry::exception_store::TelemetryExceptionPayload;
use ou_telemetry::otlp_codec::{
    log_record_to_row, metric_to_rows, profile_to_rows, span_to_row, AnyValue, ExponentialBuckets,
    ExponentialHistogramDataPoint, HistogramDataPoint, KeyValue, NumberDataPoint, NumberValue,
    OtlpLogRecord, OtlpMetric, OtlpMetricData, OtlpProfile, OtlpProfileSample, OtlpSpan,
    OtlpSpanEvent, ProfilesDictionary, RowMaterializeContext, ScalarEntityKeys, SummaryDataPoint,
    MAX_STORABLE_UNIX_NANO,
};
use ou_telemetry::valkey_gates::{QueueShedderSettings, ValkeyQueueShedder};
use ou_telemetry::wal_writer::IngestLossSink;
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig, WalWriterError};
use parking_lot::Mutex;
use serde::Serialize;
use std::collections::BTreeMap;
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;
pub(crate) type InsertLog = Arc<Mutex<Vec<(String, String)>>>;

#[derive(Debug, Clone, Serialize)]
struct TestRow {
    id: u64,
    msg: String,
}

pub(crate) async fn start_mock_clickhouse(
) -> Result<(String, InsertLog, tokio::sync::oneshot::Sender<()>), Box<dyn std::error::Error>> {
    let received: InsertLog = Arc::new(Mutex::new(Vec::new()));
    let state = Arc::clone(&received);

    let app = Router::new()
        .route(
            "/",
            post(
                |State(log): State<InsertLog>,
                 headers: http::HeaderMap,
                 uri: http::Uri,
                 body: Bytes| async move {
                    let payload = if headers
                        .get("content-encoding")
                        .and_then(|v| v.to_str().ok())
                        == Some("gzip")
                    {
                        let mut dec = GzDecoder::new(body.as_ref());
                        let mut s = String::new();
                        let _ = dec.read_to_string(&mut s);
                        s
                    } else {
                        String::from_utf8_lossy(&body).to_string()
                    };
                    log.lock()
                        .push((uri.query().unwrap_or("").to_string(), payload));
                    http::StatusCode::OK
                },
            ),
        )
        .with_state(state);

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = rx.await;
            })
            .await;
    });
    Ok((format!("http://{addr}"), received, tx))
}

#[tokio::test]
async fn wal_batching_crash_recovery_zero_loss_and_clickhouse_drain() -> TestResult {
    let dir = tempfile::tempdir()?;
    let wal_dir = dir.path().join("wal");

    // 1. Open writer with small row threshold (2 rows per flush)
    let mut cfg = WalBatcherConfig::new(WalConfig::new(&wal_dir));
    cfg.max_batch_rows = 2;
    cfg.max_batch_bytes = 64 * 1024;
    cfg.flush_interval = Duration::from_millis(20);

    {
        let writer = WalBatchWriter::open(cfg.clone())?;
        // 1st row stays in memory until 2nd triggers WAL commit
        writer
            .enqueue_rows(
                "LogItemV3",
                &[TestRow {
                    id: 1,
                    msg: "first".into(),
                }],
            )
            .await?;
        assert_eq!(writer.stats().in_memory_rows, 1);

        // 2nd row triggers automatic fsynced WAL commit!
        writer
            .enqueue_rows(
                "LogItemV3",
                &[TestRow {
                    id: 2,
                    msg: "second".into(),
                }],
            )
            .await?;
        assert_eq!(writer.stats().in_memory_rows, 0);
        assert!(writer.stats().wal_disk_bytes > 0);

        // Enqueue 3rd row to a different table and flush explicitly to simulate durability before crash
        writer
            .enqueue_rows(
                "SpanItemV3",
                &[TestRow {
                    id: 3,
                    msg: "span-1".into(),
                }],
            )
            .await?;
        let flushed = writer.flush_all_to_wal().await?;
        assert_eq!(flushed, 1);
        // Simulate sudden crash (`kill -9` / drop) BEFORE ClickHouse drain!
    }

    // 2. Reopen fresh WalBatchWriter on the exact same directory — zero data loss!
    let recovered = WalBatchWriter::open(cfg)?;
    let pending = recovered.wal().read_pending().await?;
    assert_eq!(pending.len(), 2);
    assert_eq!(pending[0].table, "LogItemV3");
    assert_eq!(pending[1].table, "SpanItemV3");

    // 3. Drain recovered WAL batches into mock ClickHouse HTTP server!
    let (ch_url, received, shutdown_tx) = start_mock_clickhouse().await?;
    let ch = ClickHouseClient::new(ClickHouseConfig::new(ch_url))?;
    let drained = recovered.drain_wal_to_clickhouse(&ch).await?;
    assert_eq!(drained, 2);
    assert_eq!(recovered.wal().read_pending().await?.len(), 0);

    {
        let inserts = received.lock();
        assert_eq!(inserts.len(), 2);
        assert!(inserts[0].1.contains("\"first\""));
        assert!(inserts[0].1.contains("\"second\""));
        assert!(inserts[1].1.contains("\"span-1\""));
    }

    let _ = shutdown_tx.send(());
    Ok(())
}

#[tokio::test]
async fn wal_flush_interval_byte_threshold_backpressure_and_background_flusher() -> TestResult {
    let dir = tempfile::tempdir()?;

    // 1. Flush by interval & flush_and_drain
    let mut cfg = WalBatcherConfig::new(WalConfig::new(dir.path().join("wal-int")));
    cfg.max_batch_rows = 1000;
    cfg.max_batch_bytes = 1024 * 1024;
    cfg.flush_interval = Duration::from_millis(15);
    let writer = Arc::new(WalBatchWriter::open(cfg)?);

    writer
        .enqueue_rows(
            "MetricItemV3",
            &[TestRow {
                id: 10,
                msg: "timed".into(),
            }],
        )
        .await?;
    assert_eq!(writer.flush_expired_to_wal().await?, 0);
    tokio::time::sleep(Duration::from_millis(25)).await;
    assert_eq!(writer.flush_expired_to_wal().await?, 1);
    assert_eq!(writer.stats().in_memory_rows, 0);

    // 2. Background flusher drains pending batches on interval and shutdown
    let (ch_url, received, ch_stop) = start_mock_clickhouse().await?;
    let ch = ClickHouseClient::new(ClickHouseConfig::new(ch_url))?;
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let handle = writer.spawn_background_flusher(ch, stop_rx);

    writer
        .enqueue_rows(
            "LogItemV3",
            &[TestRow {
                id: 11,
                msg: "bg-row".into(),
            }],
        )
        .await?;
    tokio::time::sleep(Duration::from_millis(80)).await;
    // A change to `false` is no shutdown: the flusher keeps running.
    stop_tx.send(false)?;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(!handle.is_finished());
    let _ = stop_tx.send(true);
    let _ = handle.await;

    assert!(received.lock().len() >= 2);
    let _ = ch_stop.send(());

    // 3. In-memory backpressure returns 429 / 503
    let mut bp_cfg = WalBatcherConfig::new(WalConfig::new(dir.path().join("wal-bp")));
    bp_cfg.max_in_memory_bytes = 64;
    bp_cfg.backpressure_status = 429;
    let bp_writer = WalBatchWriter::open(bp_cfg)?;
    let err = bp_writer
        .enqueue_rows(
            "LogItemV3",
            &[TestRow {
                id: 99,
                msg: "x".repeat(200),
            }],
        )
        .await
        .err()
        .ok_or("expected in-memory backpressure")?;
    assert!(matches!(
        err,
        WalWriterError::Backpressure {
            status_code: 429,
            ..
        }
    ));

    // 4. Local-disk WAL backpressure returns 503
    let mut wal_cfg = WalConfig::new(dir.path().join("wal-disk-bp"));
    wal_cfg.max_total_bytes = 64;
    wal_cfg.backpressure_status = 503;
    let mut disk_bp_cfg = WalBatcherConfig::new(wal_cfg);
    disk_bp_cfg.max_batch_rows = 1;
    let disk_writer = WalBatchWriter::open(disk_bp_cfg)?;
    let err = disk_writer
        .enqueue_rows(
            "LogItemV3",
            &[TestRow {
                id: 100,
                msg: "y".repeat(200),
            }],
        )
        .await
        .err()
        .ok_or("expected disk WAL backpressure")?;
    assert!(matches!(
        err,
        WalWriterError::Backpressure {
            status_code: 503,
            ..
        }
    ));

    // 5. Empty slice is a no-op
    assert!(disk_writer
        .enqueue_rows::<TestRow>("LogItemV3", &[])
        .await
        .is_ok());

    Ok(())
}

#[tokio::test]
async fn wal_writer_byte_threshold_flush_and_drain_empty_and_storage_errors() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut cfg = WalBatcherConfig::new(WalConfig::new(dir.path().join("wal-bytes")));
    cfg.max_batch_rows = 1000;
    cfg.max_batch_bytes = 32; // tiny byte threshold triggers immediate WAL commit
    cfg.flush_interval = Duration::from_secs(60);

    let writer = WalBatchWriter::open(cfg)?;
    assert!(format!("{writer:?}").contains("WalBatchWriter"));

    // Empty operations are safe no-ops
    assert_eq!(writer.flush_all_to_wal().await?, 0);
    assert_eq!(writer.flush_expired_to_wal().await?, 0);
    assert!(writer.enqueue_raw_lines("LogItemV3", &[], 0).await.is_ok());

    // Enqueue line exceeding max_batch_bytes triggers immediate WAL flush
    writer
        .enqueue_rows(
            "LogItemV3",
            &[TestRow {
                id: 50,
                msg: "exceeds-32-byte-batch-threshold".into(),
            }],
        )
        .await?;
    assert_eq!(writer.stats().in_memory_rows, 0);
    assert!(writer.stats().wal_disk_bytes > 0);

    // Enqueue one tiny row + flush_and_drain to mock ClickHouse
    writer
        .enqueue_raw_lines("MetricItemV3", b"{\"id\":51}\n", 1)
        .await?;
    let (ch_url, received, stop) = start_mock_clickhouse().await?;
    let ch = ClickHouseClient::new(ClickHouseConfig::new(ch_url))?;
    let drained = writer.flush_and_drain(&ch).await?;
    assert_eq!(drained, 2);
    assert_eq!(received.lock().len(), 2);
    let _ = stop.send(());

    // Verify ClickHouseError::Http converts to WalWriterError::Storage
    let storage_err = WalWriterError::from(ou_db_ch::ClickHouseError::Http("down".into()));
    assert!(matches!(storage_err, WalWriterError::Storage(_)));

    Ok(())
}

#[tokio::test]
async fn wal_writer_flush_rollback_preserves_in_memory_batch_on_disk_full() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut wal_cfg = WalConfig::new(dir.path().join("wal-rollback"));
    wal_cfg.max_total_bytes = 32; // tiny disk cap!
    wal_cfg.backpressure_status = 503;

    let mut cfg = WalBatcherConfig::new(wal_cfg);
    cfg.max_batch_rows = 10; // keep in memory on enqueue
    cfg.max_batch_bytes = 1024;
    cfg.max_in_memory_bytes = 4096;

    let writer = WalBatchWriter::open(cfg)?;
    writer
        .enqueue_rows(
            "LogItemV3",
            &[TestRow {
                id: 77,
                msg: "payload-larger-than-32-byte-wal-disk-cap".into(),
            }],
        )
        .await?;
    assert_eq!(writer.stats().in_memory_rows, 1);

    // Explicit flush hits WAL disk cap -> returns Backpressure AND restores batch into memory!
    let err = writer
        .flush_all_to_wal()
        .await
        .err()
        .ok_or("expected WAL disk backpressure on flush")?;
    assert!(matches!(
        err,
        WalWriterError::Backpressure {
            status_code: 503,
            ..
        }
    ));
    assert_eq!(writer.stats().in_memory_rows, 1);
    assert!(writer.stats().in_memory_bytes > 0);

    Ok(())
}

#[tokio::test]
async fn full_wal_restores_all_unsent_table_batches_not_only_the_failed_one() -> TestResult {
    // Regression test for #14434 Finding 2: when `flush_all_to_wal` / `flush_expired_to_wal`
    // hits WAL disk backpressure partway through multiple due tables, EVERY unsent table batch
    // must be restored to memory (zero accepted telemetry dropped!).
    let dir = tempfile::tempdir()?;
    let mut wal_cfg = WalConfig::new(dir.path().join("wal-multi-rollback"));
    // Fits any single small table batch (54..66 bytes framed), never 2+ tables (>= 108 bytes).
    wal_cfg.max_total_bytes = 80;
    wal_cfg.backpressure_status = 503;

    let mut cfg = WalBatcherConfig::new(wal_cfg);
    cfg.max_batch_rows = 100;
    cfg.max_batch_bytes = 64 * 1024;
    cfg.max_in_memory_bytes = 64 * 1024;
    cfg.flush_interval = Duration::from_millis(10);

    let writer = WalBatchWriter::open(cfg)?;
    let tables = ["LogItemV3", "SpanItemV3", "MetricItemV3", "ExceptionItemV3"];
    for (idx, table) in tables.iter().enumerate() {
        writer
            .enqueue_rows(
                table,
                &[TestRow {
                    id: idx as u64 + 1,
                    msg: format!("row-for-{table}"),
                }],
            )
            .await?;
    }
    let initial_bytes = writer.stats().in_memory_bytes;
    assert_eq!(writer.stats().in_memory_rows, 4);

    // Wait past flush_interval so all 4 tables are due, then flush_expired_to_wal -> hits WAL cap!
    tokio::time::sleep(Duration::from_millis(20)).await;
    let err = writer
        .flush_expired_to_wal()
        .await
        .err()
        .ok_or("expected WAL backpressure across 4 tables")?;
    assert!(matches!(
        err,
        WalWriterError::Backpressure {
            status_code: 503,
            ..
        }
    ));

    // Every single row across all 4 tables must still be accounted for: either committed to WAL
    // (before capacity was hit) OR restored intact in memory — ZERO rows dropped!
    let pending_wal = writer.wal().read_pending().await?;
    let wal_rows: usize = pending_wal
        .iter()
        .map(|rec| {
            rec.payload
                .split(|&b| b == b'\n')
                .filter(|line| !line.is_empty())
                .count()
        })
        .sum();
    let stats_after = writer.stats();
    assert_eq!(
        wal_rows + stats_after.in_memory_rows,
        4,
        "all 4 rows must be preserved across WAL ({wal_rows}) + memory ({})",
        stats_after.in_memory_rows
    );
    assert!(stats_after.in_memory_rows >= 3);
    assert!(stats_after.in_memory_bytes > 0);
    assert!(stats_after.in_memory_bytes <= initial_bytes);

    // Drain what fit in the WAL to mock ClickHouse, then keep flushing + draining until empty ->
    // verify all 4 tables' rows land in ClickHouse with zero loss!
    let (ch_url, received, ch_stop) = start_mock_clickhouse().await?;
    let ch = ClickHouseClient::new(ClickHouseConfig::new(ch_url))?;
    for _ in 0..8 {
        let _ = writer.drain_wal_to_clickhouse(&ch).await?;
        if writer.stats().in_memory_rows == 0 && writer.stats().wal_disk_bytes == 0 {
            break;
        }
        let _ = writer.flush_all_to_wal().await;
    }
    let _ = writer.drain_wal_to_clickhouse(&ch).await?;

    assert_eq!(writer.stats().in_memory_rows, 0);
    assert_eq!(writer.stats().wal_disk_bytes, 0);
    let combined: String = received
        .lock()
        .iter()
        .map(|(_, body)| body.as_str())
        .collect::<Vec<_>>()
        .join("");
    for table in tables {
        assert!(
            combined.contains(&format!("row-for-{table}")),
            "missing row for {table} in ClickHouse inserts: {combined}"
        );
    }

    let _ = ch_stop.send(());
    Ok(())
}

#[tokio::test]
async fn enqueue_raw_lines_preserves_exact_prev_row_count_and_does_not_retain_rejected_rows(
) -> TestResult {
    // Regression test for #14434 Finding 2 & 5 (`row_count` accounting at wal_writer.rs:306-324):
    // When 2 previously accepted rows are buffered and a 3rd incoming row triggers a WAL flush
    // that fails with Backpressure, only the 2 previously accepted rows remain in memory (exact
    // row count = 2, exact byte count = bytes_of_2_rows) so the rejected 3rd row is NOT duplicated
    // when the caller retries on 503.
    let dir = tempfile::tempdir()?;
    let mut wal_cfg = WalConfig::new(dir.path().join("wal-rowcount"));
    wal_cfg.max_total_bytes = 24; // guarantees the 3-row flush fails with Backpressure
    wal_cfg.backpressure_status = 503;

    let mut cfg = WalBatcherConfig::new(wal_cfg);
    cfg.max_batch_rows = 3;
    cfg.max_batch_bytes = 64 * 1024;
    cfg.max_in_memory_bytes = 64 * 1024;

    let writer = WalBatchWriter::open(cfg)?;
    writer
        .enqueue_raw_lines("LogItemV3", b"{\"id\":1}\n", 1)
        .await?;
    writer
        .enqueue_raw_lines("LogItemV3", b"{\"id\":2}\n", 1)
        .await?;
    assert_eq!(writer.stats().in_memory_rows, 2);
    let bytes_for_two = writer.stats().in_memory_bytes;

    let err = writer
        .enqueue_raw_lines("LogItemV3", b"{\"id\":3}\n", 1)
        .await
        .err()
        .ok_or("expected WAL backpressure on 3rd row")?;
    assert!(matches!(
        err,
        WalWriterError::Backpressure {
            status_code: 503,
            ..
        }
    ));
    assert_eq!(
        writer.stats().in_memory_rows,
        2,
        "must preserve exact pre-existing row count (2), not overwrite with incoming row_count (1) or retain rejected row (3)"
    );
    assert_eq!(writer.stats().in_memory_bytes, bytes_for_two);

    Ok(())
}

#[tokio::test]
async fn background_flusher_logs_drain_errors_and_durable_commit_survives_crash() -> TestResult {
    // 1. Background flusher logs errors instead of discarding them with `let _ = ...`.
    let (logged, _guard) = Logged::start();
    let dir = tempfile::tempdir()?;
    let wal_dir = dir.path().join("wal-bg-log");
    let mut cfg = WalBatcherConfig::new(WalConfig::new(&wal_dir));
    cfg.flush_interval = Duration::from_millis(20);
    cfg.retry_base_delay = Duration::from_millis(20);
    cfg.retry_max_delay = Duration::from_millis(40);

    let writer = Arc::new(WalBatchWriter::open(cfg.clone())?);
    // Durable request commit writes directly to WAL before returning Ok!
    let committed = writer
        .commit_request_batches_for_project(
            "proj-durable",
            vec![(
                "LogItemV3".to_string(),
                b"{\"body\":\"survives-crash\"}\n".to_vec(),
                1,
            )],
        )
        .await?;
    assert_eq!(committed, 1);
    assert_eq!(writer.stats().in_memory_rows, 0);
    assert!(writer.stats().wal_disk_bytes > 0);

    let bad_ch = ClickHouseClient::new(ClickHouseConfig {
        request_timeout: Duration::from_millis(200),
        ..ClickHouseConfig::new("http://127.0.0.1:1")
    })?;
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let handle = writer.spawn_background_flusher(bad_ch, stop_rx);
    tokio::time::sleep(Duration::from_millis(80)).await;
    let _ = stop_tx.send(true);
    let _ = handle.await;

    let drain_errors = logged.with("WAL drain held failing ClickHouse tables for retry");
    assert!(
        !drain_errors.is_empty() && drain_errors.iter().any(|line| line.contains("LogItemV3")),
        "expected background flusher to log ClickHouse drain failure, got: {:?}",
        logged.lines()
    );

    // 2. Drop the writer (simulating crash after ClickHouse failure) and reopen:
    // the durably committed batch is still on disk and drains cleanly once ClickHouse is back!
    drop(writer);
    let recovered = WalBatchWriter::open(cfg)?;
    let (ch_url, received, ch_stop) = start_mock_clickhouse().await?;
    let ch = ClickHouseClient::new(ClickHouseConfig::new(ch_url))?;
    let drained = recovered.drain_wal_to_clickhouse(&ch).await?;
    assert_eq!(drained, 1);
    assert_eq!(recovered.stats().wal_disk_bytes, 0);
    assert!(received.lock()[0].1.contains("survives-crash"));
    let _ = ch_stop.send(());

    Ok(())
}

#[tokio::test]
async fn env_source_configures_wal_limits_and_shedder_enforces_fair_per_project_backpressure(
) -> TestResult {
    let dir = tempfile::tempdir()?;
    let env = EnvSource::from_pairs([
        ("TELEMETRY_FANIN_MAX_BATCH_ROWS", "25000"),
        ("TELEMETRY_FANIN_MAX_BATCH_BYTES", "8388608"),
        ("TELEMETRY_FANIN_MAX_PENDING_BYTES", "67108864"),
        ("TELEMETRY_FANIN_MAX_WAIT_MS", "2500"),
        ("TELEMETRY_FANIN_RETRY_BASE_DELAY_MS", "150"),
        ("TELEMETRY_FANIN_RETRY_MAX_DELAY_MS", "4500"),
        ("TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT", "80"),
    ]);

    let cfg = WalBatcherConfig::from_env(dir.path().join("wal-env"), &env);
    assert_eq!(cfg.max_batch_rows, 25_000);
    assert_eq!(cfg.max_batch_bytes, 8 * 1024 * 1024);
    assert_eq!(cfg.max_in_memory_bytes, 64 * 1024 * 1024);
    assert_eq!(cfg.wal.max_segment_bytes, 8 * 1024 * 1024);
    assert_eq!(cfg.wal.max_total_bytes, 256 * 1024 * 1024);
    assert_eq!(cfg.flush_interval, Duration::from_millis(2_500));
    assert_eq!(cfg.retry_base_delay, Duration::from_millis(150));
    assert_eq!(cfg.retry_max_delay, Duration::from_millis(4_500));
    assert!(cfg.durable_commit_on_accept);

    let shed_settings = QueueShedderSettings::from_env(&env);
    assert_eq!(shed_settings.valkey_memory_limit_percent, 80);

    // Fair per-project WAL shedding: noisy project fills > 50% of WAL -> noisy project is
    // shed with 429 while quiet project continues to be admitted!
    let mut small_wal = WalConfig::new(dir.path().join("wal-shed"));
    small_wal.max_total_bytes = 1_000;
    let writer = Arc::new(WalBatchWriter::open(WalBatcherConfig::new(small_wal))?);
    let shedder = ValkeyQueueShedder::new(None, QueueShedderSettings::default())
        .with_wal_writer(Arc::clone(&writer));

    // Below 50% WAL usage -> neither project shed.
    assert!(shedder
        .check_shed("proj-noisy", BudgetSignal::Logs)
        .is_none());
    assert!(shedder
        .check_shed("proj-quiet", BudgetSignal::Logs)
        .is_none());

    // Noisy project writes ~600 bytes (60% of 1000-byte WAL -> >= 50% WAL, < 85% high-water).
    let noisy_payload = format!("{{\"msg\":\"{}\"}}\n", "a".repeat(580)).into_bytes();
    writer
        .commit_request_batches_for_project(
            "proj-noisy",
            vec![("LogItemV3".to_string(), noisy_payload, 1)],
        )
        .await?;

    // Noisy project is shed first; quiet project is NOT shed!
    assert!(shedder
        .check_shed("proj-noisy", BudgetSignal::Logs)
        .is_some());
    assert!(shedder
        .check_shed("proj-quiet", BudgetSignal::Logs)
        .is_none());

    // Push WAL past 85% high-water mark -> global shedding engages for all projects.
    let more_payload = format!("{{\"msg\":\"{}\"}}\n", "b".repeat(280)).into_bytes();
    writer
        .commit_request_batches_for_project(
            "proj-quiet",
            vec![("LogItemV3".to_string(), more_payload, 1)],
        )
        .await?;
    assert!(shedder
        .check_shed("proj-quiet", BudgetSignal::Logs)
        .is_some());

    // Drain WAL to ClickHouse -> WAL empties and both projects are admitted again!
    let (ch_url, _, ch_stop) = start_mock_clickhouse().await?;
    let ch = ClickHouseClient::new(ClickHouseConfig::new(ch_url))?;
    writer.drain_wal_to_clickhouse(&ch).await?;
    assert!(shedder
        .check_shed("proj-noisy", BudgetSignal::Logs)
        .is_none());
    assert!(shedder
        .check_shed("proj-quiet", BudgetSignal::Logs)
        .is_none());
    let _ = ch_stop.send(());

    Ok(())
}

/// What OneUptime Health says of the telemetry refused now, as it reads what
/// the processes wrote (`telemetry-refusals`).
async fn health_says(
    fleet: &TelemetryIngestRefusalsFleet,
) -> Result<Vec<HealthFinding>, Box<dyn std::error::Error>> {
    let refusals = read_telemetry_ingest_refusals(fleet, None, 85).await?;
    Ok(telemetry_refused_findings(
        Some(&refusals),
        None,
        true,
        InstallKind::Kubernetes,
    ))
}

fn ids_of(findings: &[HealthFinding]) -> Vec<&str> {
    findings.iter().map(|finding| finding.id.as_str()).collect()
}

/// A project's telemetry, committed to the WAL: `bytes` of NDJSON.
async fn commit(writer: &WalBatchWriter, project_id: &str, bytes: usize) -> TestResult {
    let line = format!("{{\"msg\":\"{}\"}}\n", "a".repeat(bytes - 11)).into_bytes();
    writer
        .commit_request_batches_for_project(project_id, vec![("LogItemV3".to_string(), line, 1)])
        .await?;
    Ok(())
}

/// The telemetry buffer on disk, filled for real (#15526): once a project
/// holds most of a half-full WAL, the shedder refuses it and writes so where
/// OneUptime Health reads it, and Health names the project, worth a look.
/// Past the high-water mark every project's is refused, written under the
/// WAL's own fields, and Health says so, to fix, with how full it is and
/// the lines it refuses from. Once ClickHouse stores what it holds, the next
/// refresh takes it all back and Health says nothing.
#[tokio::test]
async fn a_wal_filled_past_its_high_water_mark_is_said_by_oneuptime_health() -> TestResult {
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let keys =
        TelemetryRefusalsKeys::prefixed(&format!("ou-telemetry-test:{}:", uuid::Uuid::new_v4()));
    let fleet = Arc::new(
        TelemetryIngestRefusalsFleet::new(Arc::clone(&valkey))
            .with_keys(keys.clone())
            .with_process_name("app-0:1"),
    );
    let dir = tempfile::tempdir()?;
    let mut small_wal = WalConfig::new(dir.path().join("wal-health"));
    small_wal.max_total_bytes = 1_000;
    let writer = Arc::new(WalBatchWriter::open(WalBatcherConfig::new(small_wal))?);
    let shedder = ValkeyQueueShedder::new(
        Some(valkey.client().clone()),
        QueueShedderSettings {
            // Only the WAL refuses here.
            valkey_memory_limit_percent: 0,
            ..QueueShedderSettings::default()
        },
    )
    .with_wal_writer(Arc::clone(&writer))
    .with_refusals_fleet(Arc::clone(&fleet));
    let key = format!("{}app-0:1", keys.process_prefix);

    shedder.refresh().await;
    assert!(health_says(&fleet).await?.is_empty());

    // 1. A noisy project fills over half the WAL, a quiet one a little of it.
    let noisy = uuid::Uuid::new_v4().to_string();
    let quiet = uuid::Uuid::new_v4().to_string();
    commit(&writer, &noisy, 531).await?;
    commit(&writer, &quiet, 51).await?;
    assert!(shedder.check_shed(&noisy, BudgetSignal::Logs).is_some());
    assert!(shedder.check_shed(&quiet, BudgetSignal::Logs).is_none());
    shedder.refresh().await;
    let found = health_says(&fleet).await?;
    let noisy_id = format!("{TELEMETRY_REFUSED_BUFFER_PROJECT}-{noisy}");
    assert_eq!(ids_of(&found), vec![noisy_id.as_str()]);
    assert_eq!(found[0].level, InstallationHealthLevel::Warn);
    assert!(
        found[0].sentence.starts_with(&format!(
            "OneUptime is refusing telemetry from {noisy}: it holds 88% of the telemetry waiting in a buffer on disk to be stored in ClickHouse, and once that buffer is half full, OneUptime refuses a project that holds 50% of it or more."
        )),
        "{}",
        found[0].sentence
    );

    // 2. Past the high-water mark: every project's is refused, the quiet one's too.
    commit(&writer, &quiet, 250).await?;
    assert!(shedder.check_shed(&quiet, BudgetSignal::Logs).is_some());
    shedder.refresh().await;
    let raw = valkey.get(&key).await?.ok_or("the snapshot is written")?;
    let written: serde_json::Value = serde_json::from_str(&raw)?;
    assert_eq!(written["process"], "app-0:1");
    assert!(written["readAt"].as_i64().is_some_and(|at| at > 0));
    // Nothing a Node release's reader would take for Valkey's memory or the queue,
    // and what it takes no snapshot without.
    assert_eq!(written["valkeyMemoryLimitPercent"], 0);
    assert_eq!(written["isRefusingAll"], false);
    assert_eq!(written["isQueueValkeySeparate"], false);
    assert_eq!(written["projectQueueLimit"], 0);
    assert_eq!(written["projects"], serde_json::json!([]));
    // It lasts a minute unless it is written again.
    let ttl: i64 = valkey.client().pttl(&key).await?;
    assert!(ttl > 0 && ttl <= 60_000, "{ttl}");
    assert_eq!(written["isRefusingAllForWal"], true);
    assert_eq!(written["walHighWaterPercent"], 85);
    assert_eq!(written["walReleasePercent"], 68);
    assert_eq!(written["walProjectSharePercent"], 50);
    assert_eq!(written["walMaxBytes"], 1_000);
    assert_eq!(written["walProjects"][0]["projectId"], noisy.as_str());
    let used = written["walUsedBytes"]
        .as_u64()
        .ok_or("how full the WAL is")?;
    assert!((850..1_000).contains(&used), "{used}");
    let found = health_says(&fleet).await?;
    assert_eq!(
        ids_of(&found),
        vec![TELEMETRY_REFUSED_BUFFER, noisy_id.as_str()]
    );
    assert_eq!(found[0].level, InstallationHealthLevel::Fix);
    assert_eq!(
        found[0].sentence,
        format!(
            "OneUptime is refusing every project's logs, traces, metrics and other telemetry on app-0: the buffer on disk there, where telemetry waits to be stored in ClickHouse, is {}% full, and OneUptime refuses telemetry from 85% until it is under 68% again. Senders are told to retry later, so their telemetry arrives late, or never once a sender gives up. Monitors keep checking.",
            used / 10
        )
    );
    assert_eq!(
        found[0].admin_path.as_deref(),
        Some("/admin/health/clickhouse")
    );

    // 3. Stored in ClickHouse: the WAL empties, and the next refresh takes it all back.
    let (ch_url, _, ch_stop) = start_mock_clickhouse().await?;
    let ch = ClickHouseClient::new(ClickHouseConfig::new(ch_url))?;
    writer.drain_wal_to_clickhouse(&ch).await?;
    assert!(shedder.check_shed(&quiet, BudgetSignal::Logs).is_none());
    shedder.refresh().await;
    assert_eq!(valkey.get(&key).await?, None);
    assert!(health_says(&fleet).await?.is_empty());
    let _ = ch_stop.send(());
    valkey.delete(&keys.index).await?;
    Ok(())
}

/// The writer reports what it holds as Node's fan-in writer did (`registerFanInGauges`): the rows
/// still in memory by table, the bytes not yet in ClickHouse, in memory and in the write-ahead log
/// on disk, and the batches being written now. The gauges are this process's, and nextest runs
/// each test in a process of its own.
#[tokio::test]
async fn the_writer_reports_the_rows_and_bytes_it_holds_and_the_batches_it_writes() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut cfg = WalBatcherConfig::new(WalConfig::new(dir.path().join("wal")));
    cfg.max_batch_rows = 3;
    cfg.max_batch_bytes = 64 * 1024;
    let writer = Arc::new(WalBatchWriter::open(cfg)?);
    writer.observe_own_metrics();
    let gauge = |read: Vec<(f64, Vec<(String, String)>)>| -> Vec<(f64, String)> {
        read.into_iter()
            .map(|(value, attributes)| {
                let table = attributes
                    .into_iter()
                    .map(|(_, table)| table)
                    .collect::<Vec<_>>()
                    .join(",");
                (value, table)
            })
            .collect()
    };
    let row = |id: u64| TestRow {
        id,
        msg: format!("row-{id}"),
    };

    // Held in memory: by table, and in the bytes waiting.
    writer
        .enqueue_rows("oneuptime.LogItemV3", &[row(1), row(2)])
        .await?;
    writer.enqueue_rows("SpanItemV3", &[row(3)]).await?;
    assert_eq!(
        gauge(FANIN_BUFFERED_ROWS.read_now()),
        [
            (2.0, "LogItemV3".to_string()),
            (1.0, "SpanItemV3".to_string())
        ]
    );
    let in_memory = writer.stats().in_memory_bytes as f64;
    assert!(in_memory > 0.0);
    assert_eq!(
        gauge(FANIN_PENDING_BYTES.read_now()),
        [(in_memory, String::new())]
    );

    // In the write-ahead log on disk: no row in memory, its bytes still waiting.
    writer.flush_all_to_wal().await?;
    assert!(gauge(FANIN_BUFFERED_ROWS.read_now()).is_empty());
    let on_disk = writer.stats().wal_disk_bytes as f64;
    assert!(on_disk > 0.0);
    assert_eq!(
        gauge(FANIN_PENDING_BYTES.read_now()),
        [(on_disk, String::new())]
    );

    // In ClickHouse: nothing waits, and nothing is being written.
    let (ch_url, received, shutdown_tx) = start_mock_clickhouse().await?;
    let ch = ClickHouseClient::new(ClickHouseConfig::new(ch_url))?;
    writer.drain_wal_to_clickhouse(&ch).await?;
    assert_eq!(received.lock().len(), 2);
    assert_eq!(
        gauge(FANIN_PENDING_BYTES.read_now()),
        [(0.0, String::new())]
    );
    assert_eq!(
        gauge(FANIN_ACTIVE_INSERTS.read_now()),
        [(0.0, String::new())]
    );

    // A writer that is gone reads nothing.
    drop(writer);
    assert!(gauge(FANIN_PENDING_BYTES.read_now()).is_empty());
    let _ = shutdown_tx.send(());
    Ok(())
}

/// What the sink was handed as lost.
#[derive(Default)]
struct Lost(Mutex<Vec<(chrono::DateTime<chrono::Utc>, usize)>>);

impl IngestLossSink for Lost {
    fn record_storage_refused(&self, received_at: chrono::DateTime<chrono::Utc>, batches: usize) {
        self.0.lock().push((received_at, batches));
    }
}

/// A ClickHouse that refuses `BAD_VALUE` with Code 407 (row-data error) and `STORAGE_REFUSED`
/// with Code 16 (table/schema refusal), and takes the rest.
async fn start_refusing_clickhouse(
) -> Result<(String, tokio::sync::oneshot::Sender<()>), Box<dyn std::error::Error>> {
    let app = Router::new().route(
        "/",
        post(|headers: http::HeaderMap, body: Bytes| async move {
            let payload = if headers
                .get("content-encoding")
                .and_then(|value| value.to_str().ok())
                == Some("gzip")
            {
                let mut text = String::new();
                let _ = GzDecoder::new(body.as_ref()).read_to_string(&mut text);
                text
            } else {
                String::from_utf8_lossy(&body).to_string()
            };
            if payload.contains("STORAGE_REFUSED") {
                (
                    http::StatusCode::BAD_REQUEST,
                    "Code: 16. DB::Exception: No such column in table (NO_SUCH_COLUMN_IN_TABLE)",
                )
            } else if payload.contains("BAD_VALUE") {
                (
                    http::StatusCode::BAD_REQUEST,
                    "Code: 407. DB::Exception: Decimal value is too big (DECIMAL_OVERFLOW)",
                )
            } else {
                (http::StatusCode::OK, "")
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = rx.await;
            })
            .await;
    });
    Ok((format!("http://{addr}"), tx))
}

/// Row-data refusals (e.g., Code 407 `DECIMAL_OVERFLOW`) are dead-lettered and counted under
/// `row_data_rejected` without marking the whole installation as not receiving telemetry; only
/// storage-level refusals are counted as `storage_refused` and handed to the ingest-loss sink.
#[tokio::test]
async fn telemetry_clickhouse_refuses_for_good_is_counted_and_recorded_as_lost() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut cfg = WalBatcherConfig::new(WalConfig::new(dir.path().join("wal")));
    cfg.max_batch_rows = 1;
    let writer = WalBatchWriter::open(cfg)?;
    let lost = Arc::new(Lost::default());
    writer.set_loss_sink(lost.clone());

    let (ch_url, shutdown_tx) = start_refusing_clickhouse().await?;
    let ch = ClickHouseClient::new(ClickHouseConfig::new(ch_url))?;

    let row_data_rejected = [
        ("telemetry.signal", "unknown"),
        ("telemetry.surface", "fan-in"),
        ("reason", "row_data_rejected"),
    ];
    let storage_refused = [
        ("telemetry.signal", "unknown"),
        ("telemetry.surface", "fan-in"),
        ("reason", "storage_refused"),
    ];

    // 1. A sender's unreadable row value (Code 407) is dead-lettered without calling loss_sink.
    writer
        .enqueue_rows(
            "LogItemV3",
            &[TestRow {
                id: 1,
                msg: "BAD_VALUE".into(),
            }],
        )
        .await?;
    writer
        .enqueue_rows(
            "SpanItemV3",
            &[TestRow {
                id: 2,
                msg: "fine".into(),
            }],
        )
        .await?;
    writer.drain_wal_to_clickhouse(&ch).await?;
    assert_eq!(REJECTED_COUNT.sum_of(&row_data_rejected), 1.0);
    assert_eq!(REJECTED_COUNT.sum_of(&storage_refused), 0.0);
    assert!(
        lost.0.lock().is_empty(),
        "row-data rejection must never record an instance-wide ingest loss period"
    );

    // 2. A genuine storage/table refusal records storage_refused and notifies loss_sink.
    let before = chrono::Utc::now() - chrono::Duration::seconds(5);
    writer
        .enqueue_rows(
            "LogItemV3",
            &[TestRow {
                id: 3,
                msg: "STORAGE_REFUSED".into(),
            }],
        )
        .await?;
    writer.drain_wal_to_clickhouse(&ch).await?;

    assert_eq!(REJECTED_COUNT.sum_of(&storage_refused), 1.0);
    {
        let lost = lost.0.lock();
        assert_eq!(lost.len(), 1);
        let (received_at, batches) = lost[0];
        assert_eq!(batches, 1);
        assert!(received_at >= before && received_at <= chrono::Utc::now());
    }

    // 3. Nothing more is lost when ClickHouse takes it all.
    writer
        .enqueue_rows(
            "LogItemV3",
            &[TestRow {
                id: 4,
                msg: "fine too".into(),
            }],
        )
        .await?;
    writer.drain_wal_to_clickhouse(&ch).await?;
    assert_eq!(REJECTED_COUNT.sum_of(&storage_refused), 1.0);
    assert_eq!(lost.0.lock().len(), 1);
    let _ = shutdown_tx.send(());
    Ok(())
}

/// What a request that arrived at `now` has its rows made with.
fn arrived_at(now: DateTime<Utc>) -> RowMaterializeContext {
    RowMaterializeContext {
        project_id: "proj-1".to_string(),
        primary_entity_id: "svc-1".to_string(),
        primary_entity_type: "OpenTelemetry".to_string(),
        entity_keys: Vec::new(),
        scalar_entity_keys: ScalarEntityKeys::default(),
        resource_stamps: BTreeMap::new(),
        retention_days: 15,
        now,
    }
}

/// A metric of each kind, with a point of `unix_nano`.
fn points_of(unix_nano: u64) -> [OtlpMetric; 5] {
    [
        OtlpMetric {
            name: "g".to_string(),
            description: String::new(),
            unit: String::new(),
            data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                start_time_unix_nano: unix_nano,
                time_unix_nano: unix_nano,
                value: Some(NumberValue::Double(1.0)),
                ..NumberDataPoint::default()
            }]),
        },
        OtlpMetric {
            name: "s".to_string(),
            description: String::new(),
            unit: String::new(),
            data: OtlpMetricData::Sum {
                data_points: vec![NumberDataPoint {
                    start_time_unix_nano: unix_nano,
                    time_unix_nano: unix_nano,
                    value: Some(NumberValue::Int(2)),
                    ..NumberDataPoint::default()
                }],
                aggregation_temporality: 2,
                is_monotonic: true,
            },
        },
        OtlpMetric {
            name: "h".to_string(),
            description: String::new(),
            unit: String::new(),
            data: OtlpMetricData::Histogram {
                data_points: vec![HistogramDataPoint {
                    start_time_unix_nano: unix_nano,
                    time_unix_nano: unix_nano,
                    count: 1,
                    sum: Some(3.0),
                    ..HistogramDataPoint::default()
                }],
                aggregation_temporality: 2,
            },
        },
        OtlpMetric {
            name: "eh".to_string(),
            description: String::new(),
            unit: String::new(),
            data: OtlpMetricData::ExponentialHistogram {
                data_points: vec![ExponentialHistogramDataPoint {
                    start_time_unix_nano: unix_nano,
                    time_unix_nano: unix_nano,
                    count: 1,
                    sum: Some(4.0),
                    positive: ExponentialBuckets::default(),
                    negative: ExponentialBuckets::default(),
                    ..ExponentialHistogramDataPoint::default()
                }],
                aggregation_temporality: 2,
            },
        },
        OtlpMetric {
            name: "sum".to_string(),
            description: String::new(),
            unit: String::new(),
            data: OtlpMetricData::Summary(vec![SummaryDataPoint {
                start_time_unix_nano: unix_nano,
                time_unix_nano: unix_nano,
                count: 1,
                sum: 5.0,
                ..SummaryDataPoint::default()
            }]),
        },
    ]
}

#[test]
fn out_of_range_timestamps_past_2262_fall_back_to_arrival_across_all_signals() -> TestResult {
    let now = chrono::Utc
        .with_ymd_and_hms(2026, 12, 28, 12, 0, 0)
        .single()
        .ok_or("valid timestamp")?;
    let now_ns = now.timestamp_nanos_opt().ok_or("now_ns")? as u64;
    let valid_obs_ns = now_ns - 5_000_000_000;
    let ctx = arrived_at(now);

    // 1. Logs: timeUnixNano past 2262 falls back to valid observedTimeUnixNano, else arrival.
    let log_with_obs = OtlpLogRecord {
        time_unix_nano: u64::MAX,
        observed_time_unix_nano: valid_obs_ns,
        ..OtlpLogRecord::default()
    };
    let row_obs = log_record_to_row(&log_with_obs, None, None, &ctx);
    assert_eq!(row_obs.time_unix_nano, valid_obs_ns);
    assert!(row_obs.time.starts_with("2026-12-28 11:59:55"));

    let log_both_bad = OtlpLogRecord {
        time_unix_nano: u64::MAX,
        observed_time_unix_nano: MAX_STORABLE_UNIX_NANO + 1,
        ..OtlpLogRecord::default()
    };
    let row_arr = log_record_to_row(&log_both_bad, None, None, &ctx);
    assert_eq!(row_arr.time_unix_nano, now_ns);
    assert_eq!(row_arr.observed_time_unix_nano, None);
    assert!(row_arr.time.starts_with("2026-12-28 12:00:00"));

    // 2. Spans & span exceptions: start, end, and event timestamps past 2262 fall back to arrival.
    let bad_span = OtlpSpan {
        trace_id: "0123456789abcdef0123456789abcdef".to_string(),
        span_id: "0123456789abcdef".to_string(),
        name: "GET /bad-clock".to_string(),
        start_time_unix_nano: u64::MAX,
        end_time_unix_nano: u64::MAX,
        events: vec![OtlpSpanEvent {
            time_unix_nano: u64::MAX,
            name: "exception".to_string(),
            attributes: vec![
                KeyValue {
                    key: "exception.type".to_string(),
                    value: AnyValue::String("RuntimeError".to_string()),
                },
                KeyValue {
                    key: "exception.message".to_string(),
                    value: AnyValue::String("boom".to_string()),
                },
            ],
            dropped_attributes_count: 0,
        }],
        ..OtlpSpan::default()
    };
    let span_row = span_to_row(&bad_span, None, None, &ctx);
    assert_eq!(span_row.start_time_unix_nano, now_ns);
    assert_eq!(span_row.end_time_unix_nano, now_ns);
    assert!(span_row.start_time.starts_with("2026-12-28 12:00:00"));
    assert!(span_row.end_time.starts_with("2026-12-28 12:00:00"));

    let exceptions = extract_exceptions_from_span(&span_row, None, "secret", now, 15);
    assert_eq!(exceptions.len(), 1);
    let exc_row = &exceptions[0];
    assert_eq!(exc_row.time_unix_nano, now_ns);
    assert!(exc_row.time.starts_with("2026-12-28 12:00:00"));
    let payload = TelemetryExceptionPayload::from_exception_item(exc_row);
    assert_eq!(payload.occurred_at, Some(now));

    // Even if a pre-built ExceptionItemV3 carried u64::MAX, payload conversion never wraps negative.
    let mut raw_exc = exc_row.clone();
    raw_exc.time_unix_nano = u64::MAX;
    let safe_payload = TelemetryExceptionPayload::from_exception_item(&raw_exc);
    assert!(safe_payload
        .occurred_at
        .is_some_and(|dt| dt.timestamp() > 0));

    // 3. Metrics (all 5 point types): bad time falls back to arrival, bad startTime becomes None.
    for metric in &points_of(u64::MAX) {
        let rows = metric_to_rows(metric, None, None, &ctx);
        assert_eq!(rows.len(), 1, "{}", metric.name);
        assert_eq!(rows[0].time_unix_nano, now_ns, "{}", metric.name);
        assert!(rows[0].time.starts_with("2026-12-28 12:00:00"));
        assert_eq!(rows[0].start_time, None, "{}", metric.name);
        assert_eq!(rows[0].start_time_unix_nano, None, "{}", metric.name);
    }

    // 4. Profiles & profile samples: bad start, overflowing duration, and bad sample timestamp.
    let bad_profile = OtlpProfile {
        time_unix_nano: u64::MAX,
        duration_nano: u64::MAX,
        samples: vec![OtlpProfileSample {
            timestamps_unix_nano: vec![u64::MAX],
            values: vec![10],
            ..OtlpProfileSample::default()
        }],
        ..OtlpProfile::default()
    };
    let (prof_row, sample_rows, _) = profile_to_rows(
        &bad_profile,
        &ProfilesDictionary::default(),
        None,
        None,
        &ctx,
    );
    assert_eq!(prof_row.start_time_unix_nano, now_ns);
    assert_eq!(prof_row.end_time_unix_nano, now_ns);
    assert!(prof_row.start_time.starts_with("2026-12-28 12:00:00"));
    assert!(prof_row.end_time.starts_with("2026-12-28 12:00:00"));
    assert_eq!(sample_rows.len(), 1);
    assert_eq!(sample_rows[0].time_unix_nano, now_ns);
    assert!(sample_rows[0].time.starts_with("2026-12-28 12:00:00"));

    Ok(())
}

/// ClickHouse keeps the rows of each day of a table by themselves, and takes no more from anyone
/// once there are too many of them. So a record of more than a year and a month ago, or of a day to
/// come, is stored as of its arrival, and says which time it was sent with. A metric has no place to
/// say it. One of an older history is left out, as it would be a value of now.
#[test]
fn a_record_of_years_ago_or_of_a_day_to_come_is_stored_as_of_its_arrival() -> TestResult {
    const SECOND: u64 = 1_000_000_000;
    let now: DateTime<Utc> = "2026-12-28T12:00:00Z".parse()?;
    let ctx = arrived_at(now);
    let arrival = 1_798_459_200 * SECOND;
    let sent = [
        ("1971-01-02T03:04:05Z", false),
        ("2016-12-29T12:00:00Z", false),
        // 3,650 days ago.
        ("2016-12-30T12:00:00Z", false),
        ("2025-11-22T12:00:00Z", false),
        // 400 days ago.
        ("2025-11-23T12:00:00Z", true),
        ("2026-09-29T12:00:00Z", true),
        // A clock that says its local time and calls it UTC.
        ("2026-12-29T02:00:00Z", true),
        ("2026-12-30T12:00:00Z", false),
        ("2200-01-01T00:00:00Z", false),
    ];
    for (text, is_kept) in sent {
        let time: DateTime<Utc> = text.parse()?;
        let sent_at = u64::try_from(time.timestamp())? * SECOND;
        let stored = if is_kept { sent_at } else { arrival };
        let day = if is_kept { &text[..10] } else { "2026-12-28" };
        let original = (!is_kept).then_some(text);

        let log = OtlpLogRecord {
            time_unix_nano: sent_at,
            ..OtlpLogRecord::default()
        };
        let log = log_record_to_row(&log, None, None, &ctx);
        assert_eq!(
            (log.time_unix_nano, &log.time[..10]),
            (stored, day),
            "{text}"
        );
        let says = |attributes: &BTreeMap<String, String>| {
            let time = attributes.get("oneuptime.original_time");
            time.map(ToString::to_string)
        };
        assert_eq!(says(&log.attributes).as_deref(), original, "{text}");

        // It took two seconds, and broke after one.
        let span = OtlpSpan {
            start_time_unix_nano: sent_at,
            end_time_unix_nano: sent_at + 2 * SECOND,
            events: vec![OtlpSpanEvent {
                time_unix_nano: sent_at + SECOND,
                name: "exception".to_string(),
                attributes: vec![KeyValue {
                    key: "exception.message".to_string(),
                    value: AnyValue::String("boom".to_string()),
                }],
                dropped_attributes_count: 0,
            }],
            ..OtlpSpan::default()
        };
        let span = span_to_row(&span, None, None, &ctx);
        let begins = (span.start_time_unix_nano, &span.start_time[..10]);
        assert_eq!(begins, (stored, day), "{text}");
        assert_eq!(span.end_time_unix_nano, stored + 2 * SECOND, "{text}");
        assert_eq!(span.duration_unix_nano, 2 * SECOND, "{text}");
        assert_eq!(says(&span.attributes).as_deref(), original, "{text}");
        let exceptions = extract_exceptions_from_span(&span, None, "secret", now, 15);
        assert_eq!(exceptions[0].time_unix_nano, stored + SECOND, "{text}");
        assert_eq!(&exceptions[0].time[..10], day, "{text}");

        let is_of_a_history = ["2016-12-30", "2025-11-22"].contains(&&text[..10]);
        for metric in &points_of(sent_at) {
            let rows = metric_to_rows(metric, None, None, &ctx);
            let expected = usize::from(!is_of_a_history);
            assert_eq!(rows.len(), expected, "{text}: {}", metric.name);
            for row in rows {
                let time = (row.time_unix_nano, &row.time[..10]);
                assert_eq!(time, (stored, day), "{text}: {}", metric.name);
                // A series is told by its attributes, so a point does not say it.
                assert_eq!(says(&row.attributes), None, "{text}: {}", metric.name);
            }
        }

        let profile = OtlpProfile {
            time_unix_nano: sent_at,
            samples: vec![OtlpProfileSample {
                timestamps_unix_nano: vec![sent_at],
                values: vec![10],
                ..OtlpProfileSample::default()
            }],
            ..OtlpProfile::default()
        };
        let dictionary = ProfilesDictionary::default();
        let (profile, samples, _) = profile_to_rows(&profile, &dictionary, None, None, &ctx);
        let begins = (profile.start_time_unix_nano, &profile.start_time[..10]);
        assert_eq!(begins, (stored, day), "{text}");
        assert_eq!(says(&profile.attributes).as_deref(), original, "{text}");
        let sample = (samples[0].time_unix_nano, &samples[0].time[..10]);
        assert_eq!(sample, (stored, day), "{text}");
    }
    Ok(())
}

/// A log without a time of its own has that at which it was seen, when telemetry of that time is
/// kept. An exception of a span that is kept is of its own time under the same condition.
#[test]
fn the_times_beside_a_records_own_are_held_to_the_same_days() -> TestResult {
    const SECOND: u64 = 1_000_000_000;
    let now: DateTime<Utc> = "2026-12-28T12:00:00Z".parse()?;
    let ctx = arrived_at(now);
    let arrival = 1_798_459_200 * SECOND;
    let long_ago = 31_536_000 * SECOND;
    for (time, observed, stored) in [
        (0, arrival - SECOND, arrival - SECOND),
        (long_ago, arrival - SECOND, arrival - SECOND),
        (0, long_ago, arrival),
        (0, 0, arrival),
    ] {
        let log = OtlpLogRecord {
            time_unix_nano: time,
            observed_time_unix_nano: observed,
            ..OtlpLogRecord::default()
        };
        let log = log_record_to_row(&log, None, None, &ctx);
        assert_eq!(log.time_unix_nano, stored, "{time}, seen at {observed}");
        let seen = (observed > 0).then_some(observed);
        assert_eq!(log.observed_time_unix_nano, seen);
    }

    let span = OtlpSpan {
        start_time_unix_nano: arrival - 2 * SECOND,
        end_time_unix_nano: arrival - SECOND,
        events: vec![OtlpSpanEvent {
            time_unix_nano: long_ago,
            name: "exception".to_string(),
            attributes: vec![KeyValue {
                key: "exception.message".to_string(),
                value: AnyValue::String("boom".to_string()),
            }],
            dropped_attributes_count: 0,
        }],
        ..OtlpSpan::default()
    };
    let span = span_to_row(&span, None, None, &ctx);
    let exceptions = extract_exceptions_from_span(&span, None, "secret", now, 15);
    assert_eq!(exceptions[0].time_unix_nano, arrival);

    let profile = OtlpProfile {
        time_unix_nano: arrival - SECOND,
        samples: vec![OtlpProfileSample {
            timestamps_unix_nano: vec![long_ago],
            ..OtlpProfileSample::default()
        }],
        ..OtlpProfile::default()
    };
    let dictionary = ProfilesDictionary::default();
    let (_, samples, _) = profile_to_rows(&profile, &dictionary, None, None, &ctx);
    assert_eq!(samples[0].time_unix_nano, arrival - SECOND);
    Ok(())
}
