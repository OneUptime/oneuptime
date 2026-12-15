//! `MonitorMetricRetention` against a real PostgreSQL holding the Node
//! release's schema (`OU_TEST_PG_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`): the days OneUptime's own metric rows are
//! kept, as Node's `MonitorMetricUtil.getRetentionDays` reads them.

use chrono::{DateTime, Duration, Utc};
use ou_db_pg::monitor_metric_retention::{
    MonitorMetricRetention, CACHE_TTL_MS, DEFAULT_RETENTION_DAYS,
};
use parking_lot::Mutex;
use sqlx::PgPool;
use std::io;
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What is logged on the test's thread while the guard it is started with
/// lives.
#[derive(Clone, Default)]
struct Logged(Arc<Mutex<Vec<u8>>>);

impl io::Write for Logged {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Logged {
    fn start() -> (Self, tracing::subscriber::DefaultGuard) {
        let logged = Self::default();
        let writer = logged.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .without_time()
            .finish();
        (logged, tracing::subscriber::set_default(subscriber))
    }

    /// The messages logged as errors, without the level and the target.
    fn errors(&self) -> Vec<String> {
        String::from_utf8_lossy(&self.0.lock())
            .lines()
            .filter_map(|line| {
                let rest = line.trim_start().strip_prefix("ERROR")?;
                Some(rest.split_once(": ")?.1.to_string())
            })
            .collect()
    }
}

fn at(text: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
    Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
}

/// Sets the server's `monitorMetricRetentionInDays`.
async fn set_days(pool: &PgPool, days: Option<i32>) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "monitorMetricRetentionInDays" = $1
           WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
    )
    .bind(days)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn the_servers_days_are_kept_when_set_above_zero_and_thirty_otherwise() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let now = at("2026-11-03T12:00:00Z")?;
    // As a new installation leaves it: not set.
    assert_eq!(
        MonitorMetricRetention::new()
            .retention_days(&pool, now)
            .await,
        DEFAULT_RETENTION_DAYS
    );
    set_days(&pool, Some(7)).await?;
    assert_eq!(
        MonitorMetricRetention::new()
            .retention_days(&pool, now)
            .await,
        7
    );
    set_days(&pool, Some(0)).await?;
    assert_eq!(
        MonitorMetricRetention::new()
            .retention_days(&pool, now)
            .await,
        30
    );
    set_days(&pool, Some(-4)).await?;
    assert_eq!(
        MonitorMetricRetention::new()
            .retention_days(&pool, now)
            .await,
        30
    );
    // A settings row that was deleted says nothing.
    set_days(&pool, Some(9)).await?;
    sqlx::query(r#"UPDATE "GlobalConfig" SET "deletedAt" = now()"#)
        .execute(&pool)
        .await?;
    assert_eq!(
        MonitorMetricRetention::new()
            .retention_days(&pool, now)
            .await,
        30
    );
    Ok(())
}

#[tokio::test]
async fn an_answer_is_kept_for_five_minutes() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let now = at("2026-11-03T12:00:00Z")?;
    let retention = MonitorMetricRetention::new();
    set_days(&pool, Some(7)).await?;
    assert_eq!(retention.retention_days(&pool, now).await, 7);
    set_days(&pool, Some(14)).await?;
    let just_before = now + Duration::milliseconds(CACHE_TTL_MS - 1);
    assert_eq!(retention.retention_days(&pool, just_before).await, 7);
    let five_minutes_on = now + Duration::milliseconds(CACHE_TTL_MS);
    assert_eq!(retention.retention_days(&pool, five_minutes_on).await, 14);
    Ok(())
}

#[tokio::test]
async fn a_setting_that_cannot_be_read_is_thirty_days_for_five_minutes() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let now = at("2026-11-03T12:00:00Z")?;
    let retention = MonitorMetricRetention::new();
    set_days(&pool, Some(7)).await?;
    sqlx::query(
        r#"ALTER TABLE "GlobalConfig" RENAME COLUMN "monitorMetricRetentionInDays" TO "keptDays""#,
    )
    .execute(&pool)
    .await?;
    let (logged, guard) = Logged::start();
    assert_eq!(
        retention.retention_days(&pool, now).await,
        DEFAULT_RETENTION_DAYS
    );
    drop(guard);
    let errors = logged.errors();
    assert_eq!(errors.len(), 2, "logged errors: {errors:?}");
    assert_eq!(
        errors[0],
        "Error fetching monitor metric retention config, using default:"
    );
    assert!(
        errors[1].starts_with(
            r#"error returned from database: column "monitorMetricRetentionInDays" does not exist"#
        ),
        "unexpected db error: {}",
        errors[1]
    );
    sqlx::query(
        r#"ALTER TABLE "GlobalConfig" RENAME COLUMN "keptDays" TO "monitorMetricRetentionInDays""#,
    )
    .execute(&pool)
    .await?;
    // The default is kept as an answer, as Node keeps it.
    let later = now + Duration::minutes(4);
    assert_eq!(
        retention.retention_days(&pool, later).await,
        DEFAULT_RETENTION_DAYS
    );
    let five_minutes_on = now + Duration::minutes(5);
    assert_eq!(retention.retention_days(&pool, five_minutes_on).await, 7);
    Ok(())
}

#[test]
fn one_process_keeps_one_answer() {
    assert!(std::ptr::eq(
        MonitorMetricRetention::shared(),
        MonitorMetricRetention::shared()
    ));
}
