use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::routing::post;
use axum::Router;
use flate2::read::GzDecoder;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig, IngestBuffer, WalConfig};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig, WalWriterError};
use parking_lot::Mutex;
use serde::Serialize;
use std::io::Read;
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type InsertLog = Arc<Mutex<Vec<(String, String)>>>;

#[derive(Debug, Clone, Serialize)]
struct TestRow {
    id: u64,
    msg: String,
}

async fn start_mock_clickhouse(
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
            .enqueue_row(
                "LogItemV3",
                &TestRow {
                    id: 1,
                    msg: "first".into(),
                },
            )
            .await?;
        assert_eq!(writer.stats().in_memory_rows, 1);

        // 2nd row triggers automatic fsynced WAL commit!
        writer
            .enqueue_row(
                "LogItemV3",
                &TestRow {
                    id: 2,
                    msg: "second".into(),
                },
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
        .enqueue_row(
            "MetricItemV3",
            &TestRow {
                id: 10,
                msg: "timed".into(),
            },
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
        .enqueue_row(
            "LogItemV3",
            &TestRow {
                id: 11,
                msg: "bg-row".into(),
            },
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
        .enqueue_row(
            "LogItemV3",
            &TestRow {
                id: 99,
                msg: "x".repeat(200),
            },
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
        .enqueue_row(
            "LogItemV3",
            &TestRow {
                id: 100,
                msg: "y".repeat(200),
            },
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
        .enqueue_row(
            "LogItemV3",
            &TestRow {
                id: 50,
                msg: "exceeds-32-byte-batch-threshold".into(),
            },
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
        .enqueue_row(
            "LogItemV3",
            &TestRow {
                id: 77,
                msg: "payload-larger-than-32-byte-wal-disk-cap".into(),
            },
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
