//! The last write PostgreSQL refused for its full disk, for OneUptime Health
//! to say (#14998; the Node release's `PostgresDiskFullWrites`, #12766).
//!
//! A full disk does not stop PostgreSQL answering at once: it refuses writes
//! (SQLSTATE `53100`, "could not extend file ...: No space left on device"),
//! and stops only once it cannot write its WAL. OneUptime Health's `SELECT 1`
//! still goes through meanwhile, and once PostgreSQL has stopped its ping
//! says only that nothing listens.
//!
//! So a process whose statement PostgreSQL refused for its disk keeps when,
//! and PostgreSQL's error, in one Valkey key every process's OneUptime
//! Health reads ([`DISK_FULL_WRITE_KEY`], Node's): "PostgreSQL refused a
//! write because its disk is full", and, once PostgreSQL does not answer, in
//! its own finding. The key lasts [`DISK_FULL_WRITE_WINDOW`] after the last
//! refusal, so the finding goes once writes go through again.
//!
//! The statements told are those the database service runs for OneUptime's
//! models (`PostgresErrorTranslator::translate_sqlx`). Fire and forget: it
//! never makes a statement wait, a process keeps one at most every
//! [`RECORD_INTERVAL`], and a Valkey it cannot reach keeps nothing.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use serde::{Deserialize, Serialize};

/// The key every process reads (`POSTGRES_DISK_FULL_WRITE_KEY`).
pub const DISK_FULL_WRITE_KEY: &str = "oneuptime:postgres:disk-full-write";

/// How long a refusal is said after the last one (`DISK_FULL_WRITE_WINDOW_MS`).
pub const DISK_FULL_WRITE_WINDOW: Duration = Duration::from_secs(10 * 60);

/// A process keeps a refusal at most this often, however many of its
/// statements are refused: while the disk is full, every write is
/// (`RECORD_INTERVAL_MS`).
pub const RECORD_INTERVAL: Duration = Duration::from_secs(10);

/// How long a read waits for Valkey (`READ_TIMEOUT_MS`).
const READ_TIMEOUT: Duration = Duration::from_secs(1);

/// The longest error line kept.
const MAX_ERROR_LENGTH: usize = 300;

/// A write PostgreSQL refused for its disk (`InstallationHealthPostgresDiskFullWrite`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskFullWrite {
    /// When, as an ISO date.
    pub at: String,
    /// The first line of PostgreSQL's error.
    pub error: String,
}

impl DiskFullWrite {
    /// When it was refused, when the time reads as one.
    pub fn at(&self) -> Option<DateTime<Utc>> {
        DateTime::parse_from_rfc3339(&self.at)
            .ok()
            .map(|at| at.with_timezone(&Utc))
    }
}

/// Where this process keeps what it met, and under which key, once
/// [`install`] has run.
static VALKEY: OnceLock<(Arc<dyn CacheBackend>, String)> = OnceLock::new();

/// When this process last kept one, in milliseconds; `i64::MIN` before.
static LAST_RECORDED_MS: AtomicI64 = AtomicI64::new(i64::MIN);

/// Keeps the writes this process's statements meet refused for PostgreSQL's
/// disk in `valkey`, under [`DISK_FULL_WRITE_KEY`], from now on. The first
/// install stands.
pub fn install(valkey: Arc<dyn CacheBackend>) {
    install_with_key(valkey, DISK_FULL_WRITE_KEY);
}

/// [`install`], under `key`: a test's own.
pub fn install_with_key(valkey: Arc<dyn CacheBackend>, key: &str) {
    let _ = VALKEY.set((valkey, key.to_string()));
}

/// Whether PostgreSQL refused `err`'s statement for its disk: `53100`, or
/// "No space left on device" (`DatastoreFailures`' `DiskFull`).
pub fn is_disk_full(err: &sqlx::Error) -> bool {
    match err {
        sqlx::Error::Database(db_err) => {
            db_err.code().as_deref() == Some("53100")
                || db_err
                    .message()
                    .to_lowercase()
                    .contains("no space left on device")
        }
        sqlx::Error::Io(io) => io
            .to_string()
            .to_lowercase()
            .contains("no space left on device"),
        _ => false,
    }
}

/// The first line of what PostgreSQL said (`getDatastoreErrorLine`).
fn error_line(err: &sqlx::Error) -> String {
    let text = match err {
        sqlx::Error::Database(db_err) => db_err.message().to_string(),
        other => other.to_string(),
    };
    let line = text.lines().next().unwrap_or_default().trim();
    line.chars().take(MAX_ERROR_LENGTH).collect()
}

/// A statement PostgreSQL failed with `err`: kept, at `now`, when it failed
/// for PostgreSQL's disk and none was kept in the last [`RECORD_INTERVAL`];
/// any other error does nothing. Never waits: the write to Valkey runs on
/// its own.
pub fn record_at(err: &sqlx::Error, now: DateTime<Utc>) {
    if !is_disk_full(err) {
        return;
    }
    let Some((valkey, key)) = VALKEY.get() else {
        return;
    };
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let now_ms = now.timestamp_millis();
    let interval_ms = i64::try_from(RECORD_INTERVAL.as_millis()).unwrap_or(i64::MAX);
    let last = LAST_RECORDED_MS.load(Ordering::Relaxed);
    if last != i64::MIN && now_ms.saturating_sub(last) < interval_ms {
        return;
    }
    if LAST_RECORDED_MS
        .compare_exchange(last, now_ms, Ordering::Relaxed, Ordering::Relaxed)
        .is_err()
    {
        return;
    }
    let write = DiskFullWrite {
        at: now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        error: error_line(err),
    };
    let Ok(value) = serde_json::to_string(&write) else {
        return;
    };
    let (valkey, key) = (Arc::clone(valkey), key.clone());
    runtime.spawn(async move {
        if let Err(err) = valkey.set(&key, value, DISK_FULL_WRITE_WINDOW).await {
            tracing::debug!(error = %err, "Could not keep a write PostgreSQL refused for its disk.");
        }
    });
}

/// [`record_at`], now.
pub fn record(err: &sqlx::Error) {
    record_at(err, Utc::now());
}

/// The last write PostgreSQL refused for its disk, within
/// [`DISK_FULL_WRITE_WINDOW`]; `None` when there is none, or when Valkey
/// cannot be read, which says nothing either way (`PostgresDiskFullWrites.read`).
pub async fn read(cache: &dyn CacheBackend, key: &str) -> Option<DiskFullWrite> {
    let value = match tokio::time::timeout(READ_TIMEOUT, cache.get(key)).await {
        Ok(Ok(value)) => value?,
        Ok(Err(err)) => {
            tracing::debug!(error = %err, "Could not read the writes PostgreSQL refused for its disk.");
            return None;
        }
        Err(_) => return None,
    };
    let write: DiskFullWrite = serde_json::from_str(&value).ok()?;
    write.at().map(|_| write)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_write_refused_for_the_disk_is_told_from_any_other_error() {
        assert!(!is_disk_full(&sqlx::Error::RowNotFound));
        assert!(is_disk_full(&sqlx::Error::Io(std::io::Error::other(
            "write failed: No space left on device"
        ))));
        assert!(!is_disk_full(&sqlx::Error::Io(std::io::Error::other(
            "connection reset"
        ))));
        let write = DiskFullWrite {
            at: "2026-12-18T10:00:00.000Z".to_string(),
            error: "could not extend file".to_string(),
        };
        assert!(write.at().is_some());
        assert_eq!(
            DiskFullWrite {
                at: "yesterday".to_string(),
                ..write
            }
            .at(),
            None
        );
        let long_msg = format!("{}\nsecond line", "x".repeat(MAX_ERROR_LENGTH + 50));
        let line = error_line(&sqlx::Error::Io(std::io::Error::other(long_msg)));
        assert_eq!(line.chars().count(), MAX_ERROR_LENGTH);
    }

    #[tokio::test]
    async fn disk_full_write_records_rate_limits_and_reads_from_cache() -> Result<(), String> {
        let cache = Arc::new(ou_cache::LocalCacheBackend::new(64));
        let key = "test:disk-full-write";
        install_with_key(cache.clone(), key);
        // Non-disk-full error is ignored.
        record(&sqlx::Error::RowNotFound);
        assert_eq!(read(cache.as_ref(), key).await, None);

        let err = sqlx::Error::Io(std::io::Error::other(
            "could not extend file: No space left on device\ndetails",
        ));
        let t0 = Utc::now();
        LAST_RECORDED_MS.store(i64::MIN, Ordering::Relaxed);
        record_at(&err, t0);
        // Immediate duplicate within RECORD_INTERVAL is rate-limited.
        record_at(&err, t0 + chrono::Duration::seconds(1));
        tokio::time::sleep(Duration::from_millis(40)).await;
        let stored = read(cache.as_ref(), key)
            .await
            .ok_or("expected DiskFullWrite to be stored")?;
        assert!(stored.error.contains("No space left on device"));
        assert!(stored.at().is_some());

        // Invalid JSON and invalid timestamp in cache return None cleanly.
        cache
            .set(key, "not-json".to_string(), Duration::from_secs(10))
            .await
            .map_err(|e| e.to_string())?;
        assert_eq!(read(cache.as_ref(), key).await, None);
        cache
            .set(
                key,
                r#"{"at":"bad-date","error":"x"}"#.to_string(),
                Duration::from_secs(10),
            )
            .await
            .map_err(|e| e.to_string())?;
        assert_eq!(read(cache.as_ref(), key).await, None);
        Ok(())
    }
}
