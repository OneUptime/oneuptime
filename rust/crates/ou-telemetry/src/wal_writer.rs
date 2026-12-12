//! Bounded Local-Disk WAL Batching ClickHouse Writer (`wal_writer.rs`).
//!
//! Built directly on `ou_db_ch::{IngestBuffer, LocalDiskWal, ClickHouseClient}`
//! — zero external message broker required. Accumulates NDJSON (`JSONEachRow`)
//! batches per ClickHouse table bounded by `max_batch_rows`, `max_batch_bytes`,
//! `flush_interval`, and `max_in_memory_bytes`, fsyncing committed batches to
//! `LocalDiskWal` before asynchronously draining and compacting them into
//! ClickHouse.

use ou_db_ch::{
    ClickHouseClient, ClickHouseError, IngestBuffer, LocalDiskWal, WalConfig, WalRecord,
};
use parking_lot::Mutex;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::sync::Notify;

/// Configuration for `WalBatchWriter`.
#[derive(Debug, Clone)]
pub struct WalBatcherConfig {
    /// Underlying local-disk WAL configuration.
    pub wal: WalConfig,
    /// Flush a table's in-memory batch to WAL once it reaches this many rows.
    pub max_batch_rows: usize,
    /// Flush a table's in-memory batch to WAL once it reaches this many bytes.
    pub max_batch_bytes: usize,
    /// Periodic flush interval from memory to WAL (and WAL to ClickHouse).
    pub flush_interval: Duration,
    /// Hard ceiling on total buffered in-memory bytes across all tables.
    pub max_in_memory_bytes: usize,
    /// HTTP status code surfaced on memory or WAL backpressure (`429` or `503`).
    pub backpressure_status: u16,
}

impl WalBatcherConfig {
    /// Creates a `WalBatcherConfig` with production-safe bounded defaults.
    pub fn new(wal: WalConfig) -> Self {
        let bp = wal.backpressure_status;
        Self {
            wal,
            max_batch_rows: 1_000,
            max_batch_bytes: 2 * 1024 * 1024,
            flush_interval: Duration::from_secs(1),
            max_in_memory_bytes: 32 * 1024 * 1024,
            backpressure_status: bp,
        }
    }
}

/// Errors returned by `WalBatchWriter`.
#[derive(Debug, Error)]
pub enum WalWriterError {
    /// Memory buffer or local-disk WAL reached its cap -> caller MUST return HTTP `429` or `503`.
    #[error("telemetry ingest backpressure (HTTP {status_code}): {message}")]
    Backpressure {
        /// Suggested HTTP status code (`429` or `503`).
        status_code: u16,
        /// Explanation.
        message: String,
    },
    /// Row JSON serialization failure.
    #[error("row serialization error: {0}")]
    Serialize(#[from] serde_json::Error),
    /// ClickHouse or WAL I/O error.
    #[error("storage error: {0}")]
    Storage(ClickHouseError),
}

impl From<ClickHouseError> for WalWriterError {
    fn from(err: ClickHouseError) -> Self {
        match err {
            ClickHouseError::Backpressure {
                status_code,
                used_bytes,
                incoming_bytes,
                max_bytes,
            } => Self::Backpressure {
                status_code,
                message: format!(
                    "local-disk WAL full: {used_bytes} + {incoming_bytes} > {max_bytes}"
                ),
            },
            other => Self::Storage(other),
        }
    }
}

#[derive(Debug)]
struct TableBatch {
    rows: usize,
    ndjson: Vec<u8>,
    created_at: Instant,
}

impl TableBatch {
    fn new() -> Self {
        Self {
            rows: 0,
            ndjson: Vec::new(),
            created_at: Instant::now(),
        }
    }
}

#[derive(Debug)]
struct BatcherState {
    tables: HashMap<String, TableBatch>,
    in_memory_bytes: usize,
}

/// Snapshot of current batcher and WAL metrics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalBatcherStats {
    /// Bytes currently staged in memory across all tables.
    pub in_memory_bytes: usize,
    /// Rows currently staged in memory across all tables.
    pub in_memory_rows: usize,
    /// Bytes durably persisted on disk inside `LocalDiskWal`.
    pub wal_disk_bytes: u64,
}

/// Memory-bounded, per-table NDJSON batching writer backed by `LocalDiskWal`
/// and `ClickHouseClient`.
pub struct WalBatchWriter {
    config: WalBatcherConfig,
    wal: Arc<LocalDiskWal>,
    state: Mutex<BatcherState>,
    flush_notify: Arc<Notify>,
}

impl std::fmt::Debug for WalBatchWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let stats = self.stats();
        f.debug_struct("WalBatchWriter")
            .field("wal", &self.wal)
            .field("in_memory_bytes", &stats.in_memory_bytes)
            .field("in_memory_rows", &stats.in_memory_rows)
            .field("wal_disk_bytes", &stats.wal_disk_bytes)
            .finish()
    }
}

impl WalBatchWriter {
    /// Opens or recovers the underlying `LocalDiskWal` and creates a `WalBatchWriter`.
    pub fn open(config: WalBatcherConfig) -> Result<Self, WalWriterError> {
        let wal = LocalDiskWal::open(config.wal.clone())?;
        Ok(Self {
            config,
            wal: Arc::new(wal),
            state: Mutex::new(BatcherState {
                tables: HashMap::new(),
                in_memory_bytes: 0,
            }),
            flush_notify: Arc::new(Notify::new()),
        })
    }

    /// Returns a reference to the underlying `LocalDiskWal`.
    pub fn wal(&self) -> &LocalDiskWal {
        &self.wal
    }

    /// Returns a point-in-time snapshot of buffered memory and WAL disk usage.
    pub fn stats(&self) -> WalBatcherStats {
        let guard = self.state.lock();
        let in_memory_rows = guard.tables.values().map(|b| b.rows).sum();
        WalBatcherStats {
            in_memory_bytes: guard.in_memory_bytes,
            in_memory_rows,
            wal_disk_bytes: self.wal.buffered_bytes(),
        }
    }

    /// Enqueues a single serializable row for `table`, automatically flushing
    /// that table's batch to the fsynced `LocalDiskWal` when `max_batch_rows`
    /// or `max_batch_bytes` is reached.
    pub async fn enqueue_row<T: Serialize>(
        &self,
        table: &str,
        row: &T,
    ) -> Result<usize, WalWriterError> {
        let mut line = serde_json::to_vec(row)?;
        line.push(b'\n');
        self.enqueue_raw_lines(table, &line, 1).await
    }

    /// Enqueues a slice of serializable rows for `table` atomically against
    /// memory bounds, flushing to WAL whenever thresholds trigger.
    pub async fn enqueue_rows<T: Serialize>(
        &self,
        table: &str,
        rows: &[T],
    ) -> Result<usize, WalWriterError> {
        if rows.is_empty() {
            return Ok(0);
        }
        let mut buf = Vec::with_capacity(rows.len() * 128);
        for row in rows {
            serde_json::to_writer(&mut buf, row)?;
            buf.push(b'\n');
        }
        self.enqueue_raw_lines(table, &buf, rows.len()).await
    }

    /// Enqueues pre-formatted NDJSON bytes (`row_count` newline-terminated JSON rows).
    pub async fn enqueue_raw_lines(
        &self,
        table: &str,
        ndjson_lines: &[u8],
        row_count: usize,
    ) -> Result<usize, WalWriterError> {
        if ndjson_lines.is_empty() || row_count == 0 {
            return Ok(0);
        }

        let ready_to_commit: Option<WalRecord> = {
            let mut guard = self.state.lock();
            if guard.in_memory_bytes.saturating_add(ndjson_lines.len())
                > self.config.max_in_memory_bytes
            {
                return Err(WalWriterError::Backpressure {
                    status_code: self.config.backpressure_status,
                    message: format!(
                        "in-memory telemetry batch buffer full: {} + {} > {}",
                        guard.in_memory_bytes,
                        ndjson_lines.len(),
                        self.config.max_in_memory_bytes
                    ),
                });
            }

            let should_flush = {
                let batch = guard
                    .tables
                    .entry(table.to_string())
                    .or_insert_with(TableBatch::new);
                batch.ndjson.extend_from_slice(ndjson_lines);
                batch.rows = batch.rows.saturating_add(row_count);
                batch.rows >= self.config.max_batch_rows
                    || batch.ndjson.len() >= self.config.max_batch_bytes
            };
            guard.in_memory_bytes = guard.in_memory_bytes.saturating_add(ndjson_lines.len());

            if should_flush {
                let taken = guard.tables.remove(table);
                if let Some(b) = taken {
                    guard.in_memory_bytes = guard.in_memory_bytes.saturating_sub(b.ndjson.len());
                    Some(WalRecord {
                        table: table.to_string(),
                        payload: b.ndjson,
                    })
                } else {
                    None
                }
            } else {
                None
            }
        };

        if let Some(rec) = ready_to_commit {
            if let Err(err) = self.wal.append(&rec).await {
                // Restore bytes back into memory if WAL append failed (e.g. WAL backpressure)
                let mut guard = self.state.lock();
                let restored_len = rec.payload.len();
                let batch = guard
                    .tables
                    .entry(rec.table)
                    .or_insert_with(TableBatch::new);
                batch.ndjson.extend_from_slice(&rec.payload);
                batch.rows = batch.rows.saturating_add(row_count);
                guard.in_memory_bytes = guard.in_memory_bytes.saturating_add(restored_len);
                return Err(err.into());
            }
            self.flush_notify.notify_one();
            return Ok(1);
        }

        Ok(0)
    }

    /// Flushes all tables whose batch age exceeds `flush_interval` to `LocalDiskWal`.
    pub async fn flush_expired_to_wal(&self) -> Result<usize, WalWriterError> {
        let now = Instant::now();
        let interval = self.config.flush_interval;
        let to_flush: Vec<(String, TableBatch)> = {
            let mut guard = self.state.lock();
            let expired_keys: Vec<String> = guard
                .tables
                .iter()
                .filter(|(_, b)| {
                    !b.ndjson.is_empty() && now.duration_since(b.created_at) >= interval
                })
                .map(|(k, _)| k.clone())
                .collect();
            let mut out = Vec::with_capacity(expired_keys.len());
            for key in expired_keys {
                if let Some(batch) = guard.tables.remove(&key) {
                    guard.in_memory_bytes =
                        guard.in_memory_bytes.saturating_sub(batch.ndjson.len());
                    out.push((key, batch));
                }
            }
            out
        };

        self.commit_batches(to_flush).await
    }

    /// Force-flushes every staged in-memory table batch to the fsynced `LocalDiskWal`.
    pub async fn flush_all_to_wal(&self) -> Result<usize, WalWriterError> {
        let to_flush: Vec<(String, TableBatch)> = {
            let mut guard = self.state.lock();
            guard.in_memory_bytes = 0;
            guard
                .tables
                .drain()
                .filter(|(_, b)| !b.ndjson.is_empty())
                .collect()
        };

        self.commit_batches(to_flush).await
    }

    async fn commit_batches(
        &self,
        batches: Vec<(String, TableBatch)>,
    ) -> Result<usize, WalWriterError> {
        let mut committed = 0usize;
        for (table, batch) in batches {
            let rec = WalRecord {
                table,
                payload: batch.ndjson,
            };
            if let Err(err) = self.wal.append(&rec).await {
                let mut guard = self.state.lock();
                let restored_len = rec.payload.len();
                let entry = guard
                    .tables
                    .entry(rec.table)
                    .or_insert_with(TableBatch::new);
                entry.ndjson.extend_from_slice(&rec.payload);
                entry.rows = entry.rows.saturating_add(batch.rows);
                guard.in_memory_bytes = guard.in_memory_bytes.saturating_add(restored_len);
                return Err(err.into());
            }
            committed += 1;
        }
        if committed > 0 {
            self.flush_notify.notify_one();
        }
        Ok(committed)
    }

    /// Drains all committed `LocalDiskWal` segments into ClickHouse and compacts
    /// acknowledged segments. If ClickHouse is unreachable, segments stay safely
    /// on disk for the next retry.
    pub async fn drain_wal_to_clickhouse(
        &self,
        client: &ClickHouseClient,
    ) -> Result<usize, WalWriterError> {
        let flushed = client.flush_wal(&self.wal).await?;
        Ok(flushed)
    }

    /// Convenience helper: flushes memory -> WAL and drains WAL -> ClickHouse.
    pub async fn flush_and_drain(
        &self,
        client: &ClickHouseClient,
    ) -> Result<usize, WalWriterError> {
        self.flush_all_to_wal().await?;
        self.drain_wal_to_clickhouse(client).await
    }

    /// Spawns a background flush task that periodically commits aged batches to WAL
    /// and drains WAL records to ClickHouse until `shutdown` fires.
    pub fn spawn_background_flusher(
        self: &Arc<Self>,
        client: ClickHouseClient,
        mut shutdown: tokio::sync::watch::Receiver<bool>,
    ) -> tokio::task::JoinHandle<()> {
        let writer = Arc::clone(self);
        let notify = Arc::clone(&self.flush_notify);
        let interval_dur = self.config.flush_interval.max(Duration::from_millis(10));
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval_dur);
            loop {
                tokio::select! {
                    _ = ticker.tick() => {
                        let _ = writer.flush_expired_to_wal().await;
                        let _ = writer.drain_wal_to_clickhouse(&client).await;
                    }
                    _ = notify.notified() => {
                        let _ = writer.drain_wal_to_clickhouse(&client).await;
                    }
                    _ = shutdown.changed() => {
                        if *shutdown.borrow() {
                            let _ = writer.flush_all_to_wal().await;
                            let _ = writer.drain_wal_to_clickhouse(&client).await;
                            break;
                        }
                    }
                }
            }
        })
    }
}
