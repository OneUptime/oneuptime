//! How long the daily telemetry usage rows (`TelemetryUsageBilling`) are
//! kept, and their deletion once past it, as Node's
//! `TelemetryUsageBillingService.getUsageRetentionInDays` and
//! `deleteUsageOlderThanRetention` do them.
//!
//! The rows are kept for the instance's telemetry usage retention (Admin
//! Dashboard > Settings > Data Retention, `GlobalConfig
//! .telemetryUsageRetentionInDays`), held to its bounds, 120 days when it is
//! empty, with billing on or off. A row's `createdAt` is the UTC day its
//! usage is for, so a day is kept for the whole retention after it ended. A
//! retention shorter than 120 days deletes only what nothing is owed for: a
//! row reported to the payment provider, or one that costs nothing. A row
//! billing has yet to charge is kept for 120 days whatever the setting says.
//!
//! The rows are deleted a batch at a time, and no batch is started once the
//! run's deadline has passed: what is left is the next run's (#12154).

use crate::clock::JobClock;
use chrono::{DateTime, Duration, Utc};
use sqlx::PgPool;

/// The days usage rows are kept when the setting is empty
/// (`TELEMETRY_USAGE_DEFAULT_RETENTION_IN_DAYS`).
pub const TELEMETRY_USAGE_DEFAULT_RETENTION_IN_DAYS: i64 = 120;

/// The fewest days usage rows are kept, whatever is saved
/// (`TELEMETRY_USAGE_MIN_RETENTION_IN_DAYS`): well past the week metering
/// stages, so no day is counted twice.
pub const TELEMETRY_USAGE_MIN_RETENTION_IN_DAYS: i64 = 30;

/// The most days usage rows are kept, whatever is saved
/// (`TELEMETRY_USAGE_MAX_RETENTION_IN_DAYS`).
pub const TELEMETRY_USAGE_MAX_RETENTION_IN_DAYS: i64 = 3 * 365;

/// How long a row billing has yet to charge is kept, whatever the retention
/// says (`TELEMETRY_USAGE_UNREPORTED_BILLING_RETENTION_IN_DAYS`).
pub const TELEMETRY_USAGE_UNREPORTED_BILLING_RETENTION_IN_DAYS: i64 =
    TELEMETRY_USAGE_DEFAULT_RETENTION_IN_DAYS;

/// The one `GlobalConfig` row (`ObjectID.getZeroObjectID()`).
const GLOBAL_CONFIG_ID: &str = "00000000-0000-0000-0000-000000000000";

const RETENTION_SQL: &str = r#"SELECT "telemetryUsageRetentionInDays" FROM "GlobalConfig" WHERE "_id" = $1::uuid AND "deletedAt" IS NULL LIMIT 1"#;

/// A batch of every row of the days before `$1`, soft-deleted or not, as
/// Node's `hardDeleteBy` deletes `LIMIT_MAX` of them at a time: the
/// subquery reads the batch's ids, and each row is found by its id.
const DELETE_BEFORE_SQL: &str = r#"DELETE FROM "TelemetryUsageBilling" WHERE "_id" = ANY(ARRAY(SELECT "_id" FROM "TelemetryUsageBilling" WHERE "createdAt" < $1 LIMIT 10000))"#;

/// A batch of the rows of the days before `$1` reported to the payment
/// provider.
const DELETE_REPORTED_BEFORE_SQL: &str = r#"DELETE FROM "TelemetryUsageBilling" WHERE "_id" = ANY(ARRAY(SELECT "_id" FROM "TelemetryUsageBilling" WHERE "createdAt" < $1 AND "isReportedToBillingProvider" = true LIMIT 10000))"#;

/// A batch of the rows of the days before `$1` that cost nothing.
const DELETE_FREE_BEFORE_SQL: &str = r#"DELETE FROM "TelemetryUsageBilling" WHERE "_id" = ANY(ARRAY(SELECT "_id" FROM "TelemetryUsageBilling" WHERE "createdAt" < $1 AND "totalCostInUSD" <= 0 LIMIT 10000))"#;

/// The days usage rows are kept for a saved setting: the default for none
/// (or 0, or less), else the setting held to its bounds
/// (`getTelemetryUsageRetentionInDays`).
pub fn telemetry_usage_retention_in_days(configured: Option<i64>) -> i64 {
    match configured {
        Some(days) if days > 0 => days.clamp(
            TELEMETRY_USAGE_MIN_RETENTION_IN_DAYS,
            TELEMETRY_USAGE_MAX_RETENTION_IN_DAYS,
        ),
        _ => TELEMETRY_USAGE_DEFAULT_RETENTION_IN_DAYS,
    }
}

/// The days usage rows are kept, as the instance's setting says
/// (`getUsageRetentionInDays`).
pub async fn usage_retention_in_days(pool: &PgPool) -> Result<i64, sqlx::Error> {
    let configured: Option<Option<i32>> = sqlx::query_scalar(RETENTION_SQL)
        .bind(GLOBAL_CONFIG_ID)
        .fetch_optional(pool)
        .await?;
    Ok(telemetry_usage_retention_in_days(
        configured.flatten().map(i64::from),
    ))
}

/// What a deletion did (`deleteUsageOlderThanRetention`'s answer).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsageDeleted {
    /// How many rows it deleted.
    pub deleted: u64,
    /// The rows of the days before this are past the retention.
    pub cutoff: DateTime<Utc>,
    /// The days the rows are kept.
    pub retention_in_days: i64,
}

/// Which rows of the days before a cutoff a batch deletes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UsageRows {
    /// Every one.
    All,
    /// Those reported to the payment provider.
    Reported,
    /// Those that cost nothing.
    Free,
}

impl UsageRows {
    fn delete_batch_sql(self) -> &'static str {
        match self {
            Self::All => DELETE_BEFORE_SQL,
            Self::Reported => DELETE_REPORTED_BEFORE_SQL,
            Self::Free => DELETE_FREE_BEFORE_SQL,
        }
    }
}

/// Deletes the usage rows of the days past the retention, at the times
/// `clock` gives, starting no batch once `has_passed` says the run's
/// deadline has (`deleteUsageOlderThanRetention`).
pub async fn delete_usage_older_than_retention(
    pool: &PgPool,
    clock: &dyn JobClock,
    has_passed: &(dyn Fn() -> bool + Send + Sync),
) -> Result<UsageDeleted, sqlx::Error> {
    let retention_in_days = usage_retention_in_days(pool).await?;
    let cutoff = days_ago(clock, retention_in_days);

    if retention_in_days >= TELEMETRY_USAGE_UNREPORTED_BILLING_RETENTION_IN_DAYS {
        let deleted = delete_all_where(pool, UsageRows::All, cutoff, has_passed).await?;
        return Ok(UsageDeleted {
            deleted,
            cutoff,
            retention_in_days,
        });
    }

    let mut deleted = delete_all_where(pool, UsageRows::Reported, cutoff, has_passed).await?;
    deleted += delete_all_where(pool, UsageRows::Free, cutoff, has_passed).await?;
    let unreported_cutoff = days_ago(clock, TELEMETRY_USAGE_UNREPORTED_BILLING_RETENTION_IN_DAYS);
    deleted += delete_all_where(pool, UsageRows::All, unreported_cutoff, has_passed).await?;
    Ok(UsageDeleted {
        deleted,
        cutoff,
        retention_in_days,
    })
}

/// `days` whole days before now, on the clock staging reads.
fn days_ago(clock: &dyn JobClock, days: i64) -> DateTime<Utc> {
    clock.now() - Duration::seconds(days * 24 * 60 * 60)
}

/// Every `rows` of the days before `cutoff`, deleted a batch at a time until
/// a batch finds none or the deadline passes; how many (`hardDeleteAllWhere`).
async fn delete_all_where(
    pool: &PgPool,
    rows: UsageRows,
    cutoff: DateTime<Utc>,
    has_passed: &(dyn Fn() -> bool + Send + Sync),
) -> Result<u64, sqlx::Error> {
    let mut deleted = 0;
    while !has_passed() {
        let in_batch = sqlx::query(sqlx::AssertSqlSafe(rows.delete_batch_sql()))
            .bind(cutoff)
            .execute(pool)
            .await?
            .rows_affected();
        deleted += in_batch;
        if in_batch == 0 {
            break;
        }
    }
    Ok(deleted)
}
