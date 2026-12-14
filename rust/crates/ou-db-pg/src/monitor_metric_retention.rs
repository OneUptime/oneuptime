//! How long OneUptime's own metric rows are kept (Node's
//! `MonitorMetricUtil.getRetentionDays`): the rows a monitor, a data product,
//! a pipeline or any other record of OneUptime's writes to the `Metric` table
//! carry a `retentionDate` that many days after the moment they are as of.
//!
//! The days are the server's `GlobalConfig.monitorMetricRetentionInDays` when
//! it is set above 0, and 30 otherwise or when it cannot be read. What was
//! read is kept for five minutes; one process keeps one answer
//! ([`MonitorMetricRetention::shared`]), as Node's static does.

use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use sqlx::PgPool;
use std::sync::OnceLock;
use uuid::Uuid;

/// The days kept when the server says none (`DEFAULT_RETENTION_DAYS`).
pub const DEFAULT_RETENTION_DAYS: i64 = 30;

/// How long an answer is kept, in milliseconds (`CACHE_TTL_MS`): five minutes.
pub const CACHE_TTL_MS: i64 = 5 * 60 * 1000;

/// The days OneUptime's own metric rows are kept, read from the server's
/// settings and kept for [`CACHE_TTL_MS`].
#[derive(Debug, Default)]
pub struct MonitorMetricRetention {
    /// The days last read, and when.
    cached: Mutex<Option<(i64, DateTime<Utc>)>>,
}

impl MonitorMetricRetention {
    /// An answer of its own, read afresh on first use: for tests.
    pub fn new() -> Self {
        Self::default()
    }

    /// The process's answer, as Node's `MonitorMetricUtil` keeps one.
    pub fn shared() -> &'static MonitorMetricRetention {
        static SHARED: OnceLock<MonitorMetricRetention> = OnceLock::new();
        SHARED.get_or_init(MonitorMetricRetention::new)
    }

    /// The days to keep a row written `now`: the answer kept within the last
    /// five minutes, or the server's setting read afresh, [`DEFAULT_RETENTION_DAYS`]
    /// when it is not above 0 or cannot be read (logged).
    pub async fn retention_days(&self, pool: &PgPool, now: DateTime<Utc>) -> i64 {
        if let Some((days, refreshed_at)) = *self.cached.lock() {
            if now.timestamp_millis() - refreshed_at.timestamp_millis() < CACHE_TTL_MS {
                return days;
            }
        }
        let days = match read_configured_days(pool).await {
            Ok(Some(days)) if days > 0 => days,
            Ok(_) => DEFAULT_RETENTION_DAYS,
            Err(err) => {
                tracing::error!("Error fetching monitor metric retention config, using default:");
                tracing::error!("{err}");
                DEFAULT_RETENTION_DAYS
            }
        };
        *self.cached.lock() = Some((days, now));
        days
    }
}

/// `GlobalConfig.monitorMetricRetentionInDays` of the server's settings row
/// (the zero id), none when it is unset or there is no such row.
async fn read_configured_days(pool: &PgPool) -> Result<Option<i64>, sqlx::Error> {
    let days: Option<Option<i32>> = sqlx::query_scalar(
        r#"SELECT "monitorMetricRetentionInDays" FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(Uuid::nil())
    .fetch_optional(pool)
    .await?;
    Ok(days.flatten().map(i64::from))
}
