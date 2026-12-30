//! What a project's drop filters discarded, written on each filter's own row as Node's
//! `DropFilterDropRecorder` wrote it (#15346): `droppedCount` and `lastDroppedAt` of
//! `LogDropFilter` and `TraceDropFilter`, which the Drop Filters pages show, so a customer sees
//! whether a filter is eating their logs without asking anyone.
//!
//! The ingest path never waits on the database for it. Drops are added up in memory by filter
//! and written [`FLUSH_INTERVAL`] after the first one not yet written, one atomic increment per
//! filter and one write at a time. A write that fails is logged and its drops are not written
//! again: the filter may be gone, and retrying an unwritable row would only grow. Drops not yet
//! written when the process stops without draining are lost, as Node's were: these counts say
//! whether a filter matches and roughly how much, and bill no one.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use parking_lot::{Mutex, RwLock};
use sqlx::PgPool;
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// How long the drops added up wait to be written (`FLUSH_INTERVAL_MS`).
pub const FLUSH_INTERVAL: Duration = Duration::from_secs(15);

/// The kind of telemetry a filter drops, and the table its row is in (`DropFilterSignal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DropFilterSignal {
    /// A log drop filter's (`LogDropFilter`).
    Logs,
    /// A trace drop filter's (`TraceDropFilter`).
    Traces,
}

impl DropFilterSignal {
    /// Node's value for the signal, the `telemetry.signal` of the records it drops.
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Logs => "logs",
            Self::Traces => "traces",
        }
    }

    /// The table the filter's row is in.
    pub const fn table(self) -> &'static str {
        match self {
            Self::Logs => "LogDropFilter",
            Self::Traces => "TraceDropFilter",
        }
    }
}

/// The drops of one filter not yet written (`PendingDrops`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingDrops {
    /// The kind of filter.
    pub signal: DropFilterSignal,
    /// The filter's row.
    pub filter_id: Uuid,
    /// The records it dropped since its drops were last written.
    pub count: i64,
    /// When it last dropped one.
    pub last_dropped_at: DateTime<Utc>,
}

/// Where the drops are written: the filters' rows, or a test's own.
#[async_trait]
pub trait DropCountWriter: Send + Sync {
    /// Adds `drops` to its filter's row (`addToDroppedCount`).
    async fn add_dropped(&self, drops: &PendingDrops) -> Result<(), String>;
}

/// The filters' rows in PostgreSQL.
#[derive(Debug, Clone)]
pub struct PgDropCountWriter {
    pool: PgPool,
}

impl PgDropCountWriter {
    /// Writes through `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

/// The increment of a filter's row in `table`, as Node's `atomicAddToColumnsByIdWithoutHooks`
/// made it: one statement, so concurrent writers lose none of each other's drops; no `version`
/// bump, so it never fights the edit of someone changing the filter; a count that is NULL
/// starts from zero. A filter deleted since it dropped matches no row.
pub fn add_dropped_sql(signal: DropFilterSignal) -> String {
    format!(
        r#"UPDATE "{}" SET "droppedCount" = COALESCE("droppedCount", 0) + $1, "lastDroppedAt" = $2, "updatedAt" = CURRENT_TIMESTAMP WHERE "_id" = $3"#,
        signal.table()
    )
}

#[async_trait]
impl DropCountWriter for PgDropCountWriter {
    async fn add_dropped(&self, drops: &PendingDrops) -> Result<(), String> {
        // Only the table's own name is in the statement's text.
        sqlx::query(sqlx::AssertSqlSafe(add_dropped_sql(drops.signal)))
            .bind(drops.count)
            .bind(drops.last_dropped_at)
            .bind(drops.filter_id)
            .execute(&self.pool)
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}

/// Adds up each filter's drops, and writes them [`FLUSH_INTERVAL`] after the first one not yet
/// written.
pub struct DropFilterDropRecorder {
    writer: Arc<dyn DropCountWriter>,
    pending: Mutex<HashMap<(DropFilterSignal, Uuid), PendingDrops>>,
    flush_interval: Duration,
    /// Whether a timer will write what is pending.
    is_flush_armed: AtomicBool,
    /// One write at a time (`flushInFlight`), each of the drops taken before the next.
    writing: tokio::sync::Mutex<()>,
}

impl fmt::Debug for DropFilterDropRecorder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DropFilterDropRecorder")
            .field("pending", &self.pending.lock().len())
            .field("flush_interval", &self.flush_interval)
            .finish_non_exhaustive()
    }
}

impl DropFilterDropRecorder {
    /// A recorder writing with `writer` every [`FLUSH_INTERVAL`].
    pub fn new(writer: Arc<dyn DropCountWriter>) -> Arc<Self> {
        Self::with_flush_interval(writer, FLUSH_INTERVAL)
    }

    /// A recorder writing with `writer` `flush_interval` after a drop not yet written.
    pub fn with_flush_interval(
        writer: Arc<dyn DropCountWriter>,
        flush_interval: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            writer,
            pending: Mutex::new(HashMap::new()),
            flush_interval,
            is_flush_armed: AtomicBool::new(false),
            writing: tokio::sync::Mutex::new(()),
        })
    }

    /// Adds `count` records the filter `filter_id` of `signal` dropped, the last at `at`, and arms
    /// the timer that writes them (`recordDroppedRecord`). Never fails and never waits. A filter
    /// id that is no id names no row, and is not written.
    pub fn record(
        self: &Arc<Self>,
        signal: DropFilterSignal,
        filter_id: &str,
        count: i64,
        at: DateTime<Utc>,
    ) {
        if count <= 0 {
            return;
        }
        let Ok(filter_id) = Uuid::parse_str(filter_id.trim()) else {
            return;
        };
        {
            let mut pending = self.pending.lock();
            let drops = pending.entry((signal, filter_id)).or_insert(PendingDrops {
                signal,
                filter_id,
                count: 0,
                last_dropped_at: at,
            });
            drops.count = drops.count.saturating_add(count);
            drops.last_dropped_at = drops.last_dropped_at.max(at);
        }
        self.arm_flush();
    }

    /// The drops not yet written, by filter.
    pub fn pending(&self) -> Vec<PendingDrops> {
        self.pending.lock().values().cloned().collect()
    }

    /// Writes every filter's drops now, and waits for it (`flushDroppedCounts`): on the timer,
    /// and when the server drains. How many filters' rows were written; the drops of those that
    /// could not be are logged and not written again, as Node's were.
    pub async fn flush_all(&self) -> usize {
        let _writing = self.writing.lock().await;
        // Taken out before the writes, so drops counted meanwhile wait for the next.
        let batch: Vec<PendingDrops> = std::mem::take(&mut *self.pending.lock())
            .into_values()
            .collect();
        let mut written = 0;
        for drops in batch {
            match self.writer.add_dropped(&drops).await {
                Ok(()) => written += 1,
                Err(error) => tracing::warn!(
                    "DropFilterDropRecorder: failed to persist {} {} drops for filter {}: {error}",
                    drops.count,
                    drops.signal.slug(),
                    drops.filter_id
                ),
            }
        }
        written
    }

    /// Writes what is pending once `flush_interval` has passed, on the runtime it is asked from.
    /// Without one, what is pending waits for the next drop counted on a runtime, or the drain.
    fn arm_flush(self: &Arc<Self>) {
        if self.is_flush_armed.swap(true, Ordering::AcqRel) {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            self.is_flush_armed.store(false, Ordering::Release);
            return;
        };
        let recorder = Arc::clone(self);
        runtime.spawn(async move {
            tokio::time::sleep(recorder.flush_interval).await;
            recorder.is_flush_armed.store(false, Ordering::Release);
            recorder.flush_all().await;
        });
    }
}

/// The process's recorder.
static RECORDER: RwLock<Option<Arc<DropFilterDropRecorder>>> = parking_lot::const_rwlock(None);

/// Puts `recorder` in place for the process, or takes it away with `None`; the one it replaces.
pub fn install(
    recorder: Option<Arc<DropFilterDropRecorder>>,
) -> Option<Arc<DropFilterDropRecorder>> {
    std::mem::replace(&mut *RECORDER.write(), recorder)
}

/// The process's recorder, if one is in place.
pub fn installed() -> Option<Arc<DropFilterDropRecorder>> {
    RECORDER.read().clone()
}

/// Adds one record the filter `filter_id` of `signal` dropped now to the process's recorder, if
/// one is in place.
pub fn record(signal: DropFilterSignal, filter_id: &str) {
    if let Some(recorder) = RECORDER.read().as_ref() {
        recorder.record(signal, filter_id, 1, Utc::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_signal_is_nodes_and_writes_its_own_table() {
        assert_eq!(DropFilterSignal::Logs.slug(), "logs");
        assert_eq!(DropFilterSignal::Traces.slug(), "traces");
        assert_eq!(
            add_dropped_sql(DropFilterSignal::Logs),
            r#"UPDATE "LogDropFilter" SET "droppedCount" = COALESCE("droppedCount", 0) + $1, "lastDroppedAt" = $2, "updatedAt" = CURRENT_TIMESTAMP WHERE "_id" = $3"#
        );
        assert!(
            add_dropped_sql(DropFilterSignal::Traces).starts_with(r#"UPDATE "TraceDropFilter" "#)
        );
    }
}
