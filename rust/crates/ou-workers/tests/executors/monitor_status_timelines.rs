//! `Monitor:KeepCurrentStateConsistent`: stale open status rows closed, the monitors
//! repaired given their one open row's status, and monitors with no status timeline left
//! given their current status back, on a database holding a new installation's schema.

use crate::fixtures::{deps, run_job, TestResult};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_jobs::PgJobQueue;
use ou_workers::execution::JobDeadline;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// A status row, as it says it: its monitor, its status, when it starts and ends, whether the
/// owners were told, and its cause.
type StatusRow = (
    Uuid,
    Uuid,
    DateTime<Utc>,
    Option<DateTime<Utc>>,
    bool,
    Option<String>,
);

const JOB: &str = "Monitor:KeepCurrentStateConsistent";

struct Project {
    id: Uuid,
    operational: Uuid,
    offline: Uuid,
}

async fn project(pool: &PgPool) -> Result<Project, sqlx::Error> {
    let id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Timelines', $1) RETURNING _id"#,
    )
    .bind(format!("timelines-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?;
    let mut statuses = Vec::new();
    for (name, priority, operational) in [("Operational", 1, true), ("Offline", 2, false)] {
        statuses.push(
            sqlx::query_scalar(
                r#"INSERT INTO "MonitorStatus"
                     (version, "projectId", name, slug, color, priority,
                      "isOperationalState", "isOfflineState")
                   VALUES (1, $1, $2, $3, '#00ff00', $4, $5, $6) RETURNING _id"#,
            )
            .bind(id)
            .bind(name)
            .bind(format!("{name}-{}", Uuid::new_v4().simple()))
            .bind(priority)
            .bind(operational)
            .bind(!operational)
            .fetch_one(pool)
            .await?,
        );
    }
    Ok(Project {
        id,
        operational: statuses[0],
        offline: statuses[1],
    })
}

/// A monitor of `project` whose current status is `status`, created `created_at`.
async fn monitor(
    pool: &PgPool,
    project: &Project,
    status: Uuid,
    created_at: DateTime<Utc>,
    is_deleted: bool,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Monitor"
             (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId",
              "createdAt", "deletedAt")
           VALUES (1, $1, 'API', $2, 'Website', $3, $4, $5) RETURNING _id"#,
    )
    .bind(project.id)
    .bind(format!("api-{}", Uuid::new_v4().simple()))
    .bind(status)
    .bind(created_at)
    .bind(is_deleted.then(Utc::now))
    .fetch_one(pool)
    .await
}

/// A status row of `monitor`, from `starts_at`, open unless `ends_at` is given.
async fn row(
    pool: &PgPool,
    project: &Project,
    monitor: Uuid,
    status: Uuid,
    starts_at: DateTime<Utc>,
    ends_at: Option<DateTime<Utc>>,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatusTimeline"
             (version, "projectId", "monitorId", "monitorStatusId", "startsAt", "endsAt")
           VALUES (1, $1, $2, $3, $4, $5) RETURNING _id"#,
    )
    .bind(project.id)
    .bind(monitor)
    .bind(status)
    .bind(starts_at)
    .bind(ends_at)
    .fetch_one(pool)
    .await
}

async fn ends_at(pool: &PgPool, row: Uuid) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "endsAt" FROM "MonitorStatusTimeline" WHERE _id = $1"#)
        .bind(row)
        .fetch_one(pool)
        .await
}

async fn current_status(pool: &PgPool, monitor: Uuid) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "currentMonitorStatusId" FROM "Monitor" WHERE _id = $1"#)
        .bind(monitor)
        .fetch_one(pool)
        .await
}

/// The time as Postgres keeps it: whole microseconds.
fn at(minutes_ago: i64) -> DateTime<Utc> {
    let at = Utc::now() - ChronoDuration::minutes(minutes_ago);
    DateTime::from_timestamp_micros(at.timestamp_micros()).unwrap_or(at)
}

/// An open row with a later row on its monitor is closed where that row starts; a monitor
/// repaired, left with one open row, takes that row's status. A monitor with no stale row
/// is not touched, whatever its status says: only a repair makes its open row certain.
#[tokio::test]
async fn stale_open_rows_are_closed_and_a_repaired_monitor_takes_its_one_open_rows_status(
) -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let project = project(&pool).await?;
    let created = at(600);

    // Two rows written at once by a race: the earlier was never closed, and the monitor
    // says the orphan's status.
    let raced = monitor(&pool, &project, project.offline, created, false).await?;
    let orphan = row(&pool, &project, raced, project.offline, at(180), None).await?;
    let current = row(&pool, &project, raced, project.operational, at(120), None).await?;

    // An open row whose later row is closed: stale, and closed; no open row is left.
    let lone = monitor(&pool, &project, project.offline, created, false).await?;
    let stale = row(&pool, &project, lone, project.offline, at(180), None).await?;
    row(
        &pool,
        &project,
        lone,
        project.operational,
        at(120),
        Some(at(60)),
    )
    .await?;

    // One open row, and a status that disagrees: no stale row, so nothing to repair.
    let steady = monitor(&pool, &project, project.offline, created, false).await?;
    let only = row(&pool, &project, steady, project.operational, at(120), None).await?;

    let result = run_job(&deps, JOB, JobDeadline::none()).await?;
    assert_eq!(result.records_processed, 2, "{}", result.summary);
    assert_eq!(
        ends_at(&pool, orphan).await?,
        Some(at_of(&pool, current).await?)
    );
    assert_eq!(ends_at(&pool, current).await?, None);
    assert_eq!(
        current_status(&pool, raced).await?,
        Some(project.operational)
    );
    assert_eq!(
        ends_at(&pool, stale).await?,
        Some(at_of_start(&pool, lone).await?)
    );
    assert_eq!(current_status(&pool, lone).await?, Some(project.offline));
    assert_eq!(ends_at(&pool, only).await?, None);
    assert_eq!(current_status(&pool, steady).await?, Some(project.offline));

    // Nothing is left to repair.
    let again = run_job(&deps, JOB, JobDeadline::none()).await?;
    assert_eq!(again.records_processed, 0, "{}", again.summary);
    Ok(())
}

async fn at_of(pool: &PgPool, row: Uuid) -> Result<DateTime<Utc>, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "startsAt" FROM "MonitorStatusTimeline" WHERE _id = $1"#)
        .bind(row)
        .fetch_one(pool)
        .await
}

/// When `monitor`'s latest row starts.
async fn at_of_start(pool: &PgPool, monitor: Uuid) -> Result<DateTime<Utc>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT MAX("startsAt") FROM "MonitorStatusTimeline" WHERE "monitorId" = $1"#,
    )
    .bind(monitor)
    .fetch_one(pool)
    .await
}

/// A monitor with no status timeline left is given its current status back as one open
/// row, from its last status change in its feed or else from when it was created, saying
/// why and notifying nobody. One created in the last hour, or deleted, is left alone, and a
/// second run restores nothing.
#[tokio::test]
async fn a_monitor_with_no_status_timeline_left_gets_its_current_status_back() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let project = project(&pool).await?;

    let with_feed = monitor(&pool, &project, project.offline, at(120), false).await?;
    let changed_at = at(90);
    sqlx::query(
        r#"INSERT INTO "MonitorFeed"
             (version, "projectId", "monitorId", "feedInfoInMarkdown",
              "monitorFeedEventType", "displayColor", "postedAt")
           VALUES (1, $1, $2, 'Status changed to Offline', 'MonitorStatusChanged', '#ff0000', $3)"#,
    )
    .bind(project.id)
    .bind(with_feed)
    .bind(changed_at)
    .execute(&pool)
    .await?;
    let created_at = at(180);
    let without_feed = monitor(&pool, &project, project.operational, created_at, false).await?;
    let too_new = monitor(&pool, &project, project.operational, at(10), false).await?;
    let deleted = monitor(&pool, &project, project.operational, at(180), true).await?;

    let result = run_job(&deps, JOB, JobDeadline::none()).await?;
    assert_eq!(result.records_processed, 2, "{}", result.summary);
    let restored: Vec<StatusRow> = sqlx::query_as(
        r#"SELECT "monitorId", "monitorStatusId", "startsAt", "endsAt",
                      "isOwnerNotified", "rootCause"
               FROM "MonitorStatusTimeline"
               ORDER BY "startsAt" ASC"#,
    )
    .fetch_all(&pool)
    .await?;
    let cause = Some(
        "Restored by OneUptime. This monitor's status history had been deleted, so its current status was recorded again, starting at its last recorded status change (or when the monitor was created)."
            .to_string(),
    );
    assert_eq!(
        restored,
        vec![
            (
                without_feed,
                project.operational,
                created_at,
                None,
                true,
                cause.clone()
            ),
            (with_feed, project.offline, changed_at, None, true, cause),
        ]
    );
    for left in [too_new, deleted] {
        let rows: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "MonitorStatusTimeline" WHERE "monitorId" = $1"#,
        )
        .bind(left)
        .fetch_one(&pool)
        .await?;
        assert_eq!(rows, 0);
    }

    let again = run_job(&deps, JOB, JobDeadline::none()).await?;
    assert_eq!(again.records_processed, 0, "{}", again.summary);
    Ok(())
}

/// That a monitor was created is said in its feed at the end of its create. Where that is missing
/// the rest of the create is queued, unless the feed would not say so any more: the monitor is
/// older than every feed, or its entry was due to be deleted by its age.
#[tokio::test]
async fn the_rest_of_a_create_that_came_to_no_end_is_queued() -> TestResult {
    const DAY: i64 = 24 * 60;
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project = project(&pool).await?;
    let mut monitors = Vec::new();
    for (minutes_ago, is_said) in [
        (700 * DAY, false),
        (600 * DAY, true),
        (500 * DAY, false),
        (3 * DAY, false),
        (2 * DAY, true),
        (5, false),
    ] {
        let created_at = at(minutes_ago);
        let monitor = monitor(&pool, &project, project.operational, created_at, false).await?;
        monitors.push(monitor);
        if is_said {
            sqlx::query(
                r#"INSERT INTO "MonitorFeed"
                     (version, "projectId", "monitorId", "feedInfoInMarkdown",
                      "monitorFeedEventType", "displayColor", "postedAt", "createdAt")
                   VALUES (1, $1, $2, 'Monitor Created', 'MonitorCreated', '#00ff00', $3, $3)"#,
            )
            .bind(project.id)
            .bind(monitor)
            .bind(created_at)
            .execute(&pool)
            .await?;
        }
    }
    let [_, _, old, recent, _, _] = monitors[..] else {
        return Err("six monitors".into());
    };

    for (kept_for_days, expected) in [(0, vec![old, recent]), (400, vec![recent])] {
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "version", "monitorStatusHistoryRetentionInDays")
               VALUES ($1, 1, $2)
               ON CONFLICT ("_id") DO UPDATE
               SET "monitorStatusHistoryRetentionInDays" = EXCLUDED."monitorStatusHistoryRetentionInDays""#,
        )
        .bind(Uuid::nil())
        .bind(kept_for_days)
        .execute(&pool)
        .await?;
        run_job(&deps, JOB, JobDeadline::none()).await?;
        let mut queued: Vec<Value> =
            sqlx::query_scalar(r#"DELETE FROM "ou_jobs" RETURNING "payload""#)
                .fetch_all(&pool)
                .await?;
        queued.sort_by_key(|job| {
            expected
                .iter()
                .position(|monitor| job["data"]["recordId"] == json!(monitor))
        });
        assert_eq!(queued.len(), expected.len(), "{queued:?}");
        for (job, monitor) in queued.iter().zip(expected) {
            assert_eq!(job["jobName"], "RecordCreatedFollowUp");
            assert_eq!(job["data"]["recordType"], "Monitor");
            assert_eq!(job["data"]["recordId"], json!(monitor));
            assert_eq!(job["data"]["isQuiet"], json!(true));
        }
    }
    Ok(())
}
