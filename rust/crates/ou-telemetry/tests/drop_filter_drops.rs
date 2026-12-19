//! What a project's drop filters discarded is written on each filter's own row, as Node's
//! `DropFilterDropRecorder` wrote it (#15346): added up by filter, and written a flush interval
//! after the first drop not yet written, as one increment of `droppedCount` and the time of the
//! last drop, `lastDroppedAt`. The Drop Filters pages show both.

mod logged;

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use logged::Logged;
use ou_telemetry::drop_filter_drops::{
    self, DropCountWriter, DropFilterDropRecorder, DropFilterSignal, PendingDrops,
    PgDropCountWriter,
};
use parking_lot::Mutex;
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What a test's writer was asked to write, failing while told to.
#[derive(Default)]
struct Written {
    drops: Mutex<Vec<PendingDrops>>,
    fail: Mutex<bool>,
}

#[async_trait]
impl DropCountWriter for Written {
    async fn add_dropped(&self, drops: &PendingDrops) -> Result<(), String> {
        if *self.fail.lock() {
            return Err("the database is away".to_string());
        }
        self.drops.lock().push(drops.clone());
        Ok(())
    }
}

/// Waits until `written` holds `count` writes, or five seconds have passed.
async fn wait_for_writes(written: &Written, count: usize) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while written.drops.lock().len() < count && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn each_filters_drops_are_added_up_and_written_once_the_interval_has_passed() -> TestResult {
    let written = Arc::new(Written::default());
    let recorder =
        DropFilterDropRecorder::with_flush_interval(written.clone(), Duration::from_millis(50));
    let filter = Uuid::new_v4();
    let other = Uuid::new_v4();
    let now = Utc::now();
    let later = now + ChronoDuration::seconds(3);

    recorder.record(DropFilterSignal::Logs, &filter.to_string(), 2, later);
    recorder.record(DropFilterSignal::Logs, &filter.to_string(), 3, now);
    recorder.record(DropFilterSignal::Traces, &other.to_string(), 1, now);
    // A filter id that is no id, and nothing dropped, are not written.
    recorder.record(DropFilterSignal::Logs, "not-an-id", 1, now);
    recorder.record(DropFilterSignal::Logs, &filter.to_string(), 0, now);
    assert_eq!(recorder.pending().len(), 2);
    assert!(written.drops.lock().is_empty());

    wait_for_writes(&written, 2).await;
    let mut drops = written.drops.lock().clone();
    drops.sort_by_key(|drops| drops.count);
    assert_eq!(
        drops,
        vec![
            PendingDrops {
                signal: DropFilterSignal::Traces,
                filter_id: other,
                count: 1,
                last_dropped_at: now,
            },
            // The last drop is the latest, whatever the order they were counted in.
            PendingDrops {
                signal: DropFilterSignal::Logs,
                filter_id: filter,
                count: 5,
                last_dropped_at: later,
            },
        ]
    );
    assert!(recorder.pending().is_empty());

    // A drop after the write is written on its own, by the next timer.
    recorder.record(DropFilterSignal::Logs, &filter.to_string(), 1, later);
    wait_for_writes(&written, 3).await;
    assert_eq!(written.drops.lock().len(), 3);
    assert_eq!(written.drops.lock()[2].count, 1);
    Ok(())
}

#[tokio::test]
async fn drops_a_write_could_not_take_are_logged_and_not_written_again() -> TestResult {
    let (logged, _guard) = Logged::start();
    let written = Arc::new(Written::default());
    let recorder =
        DropFilterDropRecorder::with_flush_interval(written.clone(), Duration::from_secs(3600));
    let filter = Uuid::new_v4();
    *written.fail.lock() = true;
    recorder.record(DropFilterSignal::Logs, &filter.to_string(), 4, Utc::now());

    assert_eq!(recorder.flush_all().await, 0);
    assert!(recorder.pending().is_empty());
    assert_eq!(
        logged
            .with(&format!(
                "failed to persist 4 logs drops for filter {filter}: the database is away"
            ))
            .len(),
        1
    );

    *written.fail.lock() = false;
    assert_eq!(recorder.flush_all().await, 0);
    assert!(written.drops.lock().is_empty());
    Ok(())
}

#[tokio::test]
async fn the_process_recorder_counts_a_drop_only_while_one_is_installed() -> TestResult {
    let filter = Uuid::new_v4();
    install_none();
    drop_filter_drops::record(DropFilterSignal::Traces, &filter.to_string());

    let written = Arc::new(Written::default());
    let recorder =
        DropFilterDropRecorder::with_flush_interval(written.clone(), Duration::from_secs(3600));
    drop_filter_drops::install(Some(Arc::clone(&recorder)));
    drop_filter_drops::record(DropFilterSignal::Traces, &filter.to_string());
    drop_filter_drops::record(DropFilterSignal::Traces, &filter.to_string());
    let pending = recorder.pending();
    install_none();

    assert_eq!(pending.len(), 1);
    assert_eq!(
        (pending[0].signal, pending[0].filter_id, pending[0].count),
        (DropFilterSignal::Traces, filter, 2)
    );
    Ok(())
}

fn install_none() {
    drop_filter_drops::install(None);
}

async fn add_project(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'P', $2)"#,
    )
    .bind(project_id)
    .bind(format!("p-{project_id}"))
    .execute(pool)
    .await?;
    Ok(project_id)
}

async fn add_filter(pool: &PgPool, table: &str, project_id: Uuid) -> Result<Uuid, sqlx::Error> {
    let filter_id = Uuid::new_v4();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" ("_id", "projectId", "name", "version", "filterQuery", "action", "isEnabled") VALUES ($1, $2, 'Filter', 1, 'severityText = ''DEBUG''', 'drop', true)"#
    )))
    .bind(filter_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    Ok(filter_id)
}

/// A filter's `droppedCount`, `lastDroppedAt` and `version`.
async fn counts_of(
    pool: &PgPool,
    table: &str,
    filter_id: Uuid,
) -> Result<(i64, Option<DateTime<Utc>>, i32), sqlx::Error> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "droppedCount", "lastDroppedAt", "version" FROM "{table}" WHERE "_id" = $1"#
    )))
    .bind(filter_id)
    .fetch_one(pool)
    .await?;
    Ok((
        row.try_get("droppedCount")?,
        row.try_get("lastDroppedAt")?,
        row.try_get("version")?,
    ))
}

#[tokio::test]
async fn a_filters_row_counts_what_it_dropped_and_when_it_last_did() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = add_project(&pool).await?;
    let log_filter = add_filter(&pool, "LogDropFilter", project_id).await?;
    let trace_filter = add_filter(&pool, "TraceDropFilter", project_id).await?;
    let recorder = DropFilterDropRecorder::with_flush_interval(
        Arc::new(PgDropCountWriter::new(pool.clone())),
        Duration::from_secs(3600),
    );
    let first = Utc::now() - ChronoDuration::minutes(5);
    let last = Utc::now() - ChronoDuration::minutes(1);
    assert_eq!(
        counts_of(&pool, "LogDropFilter", log_filter).await?,
        (0, None, 1)
    );

    recorder.record(DropFilterSignal::Logs, &log_filter.to_string(), 2, first);
    recorder.record(
        DropFilterSignal::Traces,
        &trace_filter.to_string(),
        7,
        first,
    );
    assert_eq!(recorder.flush_all().await, 2);
    recorder.record(DropFilterSignal::Logs, &log_filter.to_string(), 3, last);
    assert_eq!(recorder.flush_all().await, 1);

    // Added to, the time of the last drop kept, and the filter's version left alone, so an edit
    // of the filter is not refused for it.
    let (count, at, version) = counts_of(&pool, "LogDropFilter", log_filter).await?;
    assert_eq!((count, version), (5, 1));
    assert_eq!(
        at.map(|at| at.timestamp_millis()),
        Some(last.timestamp_millis())
    );
    let (count, at, version) = counts_of(&pool, "TraceDropFilter", trace_filter).await?;
    assert_eq!((count, version), (7, 1));
    assert_eq!(
        at.map(|at| at.timestamp_millis()),
        Some(first.timestamp_millis())
    );

    // A filter deleted since it dropped is no error: its drops match no row.
    let gone = Uuid::new_v4();
    recorder.record(DropFilterSignal::Logs, &gone.to_string(), 1, last);
    assert_eq!(recorder.flush_all().await, 1);
    Ok(())
}
