//! `Monitor:ClearStoredLogScreenshots`, `Monitor:TrimOversizedStoredChecks` and
//! `Monitor:TrimAgedStoredChecks`: what incidents, alerts and monitor status changes keep of
//! the check behind them, trimmed as Node's `Retention` walks trim it. Each runs on a database
//! holding the schema a new installation has, over rows written as the product writes them:
//! an incident or an alert keeping the check that opened it, a change of its state or of a
//! monitor's status keeping the check behind the change.

use crate::fixtures::{deps, run_job, TestResult};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use chrono::{Duration as ChronoDuration, Utc};
use ou_cache::CacheBackend;
use ou_workers::catalog::find_job_spec;
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::stored_checks::{
    clear_stored_log_screenshots, run_stored_log_screenshots, StoredCheckLimits, StoredLogTable,
    STORED_LOG_TABLES, TRIMMED_BY_CLEANUP_FIELD, TRIMMED_FOR_AGE_FIELD,
};
use rand::RngCore;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use uuid::Uuid;

const CLEAR: &str = "Monitor:ClearStoredLogScreenshots";
const OVERSIZED: &str = "Monitor:TrimOversizedStoredChecks";
const AGED: &str = "Monitor:TrimAgedStoredChecks";

const CLEARED_MARKER: &str = "ClearStoredLogScreenshots:";
const OVERSIZED_MARKER: &str = "TrimOversizedStoredChecks:";

/// Node's sentences, as a trimmed check keeps them.
const TRIMMED_BY_CLEANUP_NOTE: &str = "This check was stored before stored checks were limited in size, and was trimmed afterwards: it kept the series this record is about, if any, and the evaluation's other fields, not every series of the evaluation.";
const TRIMMED_FOR_AGE_NOTE: &str = "This check was kept in full for keptInFullForDays days and then trimmed to its summary: its evaluation summary and its smaller fields. removedFields lists the fields that went.";

type Failure = Box<dyn std::error::Error>;

// ---------------------------------------------------------------------------------------------
// Writing rows as the product writes them
// ---------------------------------------------------------------------------------------------

/// A project with what its incidents, alerts and monitor status changes need.
struct Project {
    id: Uuid,
    incident_state: Uuid,
    incident_severity: Uuid,
    alert_state: Uuid,
    alert_severity: Uuid,
    monitor_status: Uuid,
    monitor: Uuid,
}

async fn project(pool: &PgPool) -> Result<Project, sqlx::Error> {
    let id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Stored checks', $1) RETURNING _id"#,
    )
    .bind(format!("project-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?;
    let incident_state: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentState"
             (version, "projectId", name, slug, color, "order",
              "isCreatedState", "isAcknowledgedState", "isResolvedState")
           VALUES (1, $1, 'Identified', $2, '#ff0000', 1, TRUE, FALSE, FALSE) RETURNING _id"#,
    )
    .bind(id)
    .bind(format!("identified-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?;
    let incident_severity: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Critical', $2, '#ff0000', 1) RETURNING _id"#,
    )
    .bind(id)
    .bind(format!("critical-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?;
    let alert_state: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AlertState"
             (version, "projectId", name, color, "order",
              "isCreatedState", "isAcknowledgedState", "isResolvedState")
           VALUES (1, $1, 'Created', '#ff0000', 1, TRUE, FALSE, FALSE) RETURNING _id"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    let alert_severity: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AlertSeverity" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'High', $2, '#ff0000', 1) RETURNING _id"#,
    )
    .bind(id)
    .bind(format!("high-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?;
    let monitor_status: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus"
             (version, "projectId", name, slug, color, priority,
              "isOperationalState", "isOfflineState")
           VALUES (1, $1, 'Offline', $2, '#ff0000', 2, FALSE, TRUE) RETURNING _id"#,
    )
    .bind(id)
    .bind(format!("offline-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?;
    let monitor: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Monitor"
             (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
           VALUES (1, $1, 'Checkout', $2, 'Synthetic Monitor', $3) RETURNING _id"#,
    )
    .bind(id)
    .bind(format!("checkout-{}", Uuid::new_v4().simple()))
    .bind(monitor_status)
    .fetch_one(pool)
    .await?;
    Ok(Project {
        id,
        incident_state,
        incident_severity,
        alert_state,
        alert_severity,
        monitor_status,
        monitor,
    })
}

/// How a row is written: the check it keeps, how many days ago it began (the change, the
/// incident's declaration, the alert's creation), whether it is deleted, the series its
/// incident or alert is about, and its id.
#[derive(Debug, Clone, Default)]
struct Row {
    log: Option<Value>,
    days_ago: i64,
    is_deleted: bool,
    series: Option<&'static str>,
    id: Option<Uuid>,
}

impl Row {
    fn keeping(log: Value) -> Self {
        Self {
            log: Some(log),
            ..Self::default()
        }
    }
}

async fn incident(pool: &PgPool, project: &Project, row: &Row) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Incident"
             (_id, version, "projectId", title, slug, "currentIncidentStateId",
              "incidentSeverityId", "createdStateLog", "declaredAt", "seriesFingerprint",
              "deletedAt")
           VALUES ($1, 1, $2, 'Checkout fails', $3, $4, $5, $6::jsonb, $7, $8, $9)
           RETURNING _id"#,
    )
    .bind(row.id.unwrap_or_else(Uuid::new_v4))
    .bind(project.id)
    .bind(format!("incident-{}", Uuid::new_v4().simple()))
    .bind(project.incident_state)
    .bind(project.incident_severity)
    .bind(row.log.as_ref().map(Value::to_string))
    .bind(Utc::now() - ChronoDuration::days(row.days_ago))
    .bind(row.series)
    .bind(row.is_deleted.then(Utc::now))
    .fetch_one(pool)
    .await
}

async fn alert(pool: &PgPool, project: &Project, row: &Row) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Alert"
             (_id, version, "projectId", title, "currentAlertStateId", "alertSeverityId",
              "createdStateLog", "createdAt", "seriesFingerprint", "deletedAt")
           VALUES ($1, 1, $2, 'Checkout fails', $3, $4, $5::jsonb, $6, $7, $8)
           RETURNING _id"#,
    )
    .bind(row.id.unwrap_or_else(Uuid::new_v4))
    .bind(project.id)
    .bind(project.alert_state)
    .bind(project.alert_severity)
    .bind(row.log.as_ref().map(Value::to_string))
    .bind(Utc::now() - ChronoDuration::days(row.days_ago))
    .bind(row.series)
    .bind(row.is_deleted.then(Utc::now))
    .fetch_one(pool)
    .await
}

/// The incident or alert a change of state is of: about `series`, keeping no check itself.
fn parent(row: &Row) -> Row {
    Row {
        series: row.series,
        ..Row::default()
    }
}

/// Writes a row of `table` keeping `row.log`.
async fn write(
    pool: &PgPool,
    project: &Project,
    table: StoredLogTable,
    row: Row,
) -> Result<Uuid, sqlx::Error> {
    let id = row.id.unwrap_or_else(Uuid::new_v4);
    let log = row.log.as_ref().map(Value::to_string);
    let starts_at = Utc::now() - ChronoDuration::days(row.days_ago);
    let deleted_at = row.is_deleted.then(Utc::now);
    match table {
        StoredLogTable::Incident => {
            incident(
                pool,
                project,
                &Row {
                    id: Some(id),
                    ..row
                },
            )
            .await
        }
        StoredLogTable::Alert => {
            alert(
                pool,
                project,
                &Row {
                    id: Some(id),
                    ..row
                },
            )
            .await
        }
        StoredLogTable::IncidentStateTimeline => {
            let incident = incident(pool, project, &parent(&row)).await?;
            sqlx::query_scalar(
                r#"INSERT INTO "IncidentStateTimeline"
                     (_id, version, "projectId", "incidentId", "incidentStateId",
                      "stateChangeLog", "startsAt", "deletedAt")
                   VALUES ($1, 1, $2, $3, $4, $5::jsonb, $6, $7) RETURNING _id"#,
            )
            .bind(id)
            .bind(project.id)
            .bind(incident)
            .bind(project.incident_state)
            .bind(log)
            .bind(starts_at)
            .bind(deleted_at)
            .fetch_one(pool)
            .await
        }
        StoredLogTable::AlertStateTimeline => {
            let alert = alert(pool, project, &parent(&row)).await?;
            sqlx::query_scalar(
                r#"INSERT INTO "AlertStateTimeline"
                     (_id, version, "projectId", "alertId", "alertStateId",
                      "stateChangeLog", "startsAt", "deletedAt")
                   VALUES ($1, 1, $2, $3, $4, $5::jsonb, $6, $7) RETURNING _id"#,
            )
            .bind(id)
            .bind(project.id)
            .bind(alert)
            .bind(project.alert_state)
            .bind(log)
            .bind(starts_at)
            .bind(deleted_at)
            .fetch_one(pool)
            .await
        }
        StoredLogTable::MonitorStatusTimeline => {
            sqlx::query_scalar(
                r#"INSERT INTO "MonitorStatusTimeline"
                     (_id, version, "projectId", "monitorId", "monitorStatusId",
                      "statusChangeLog", "startsAt", "deletedAt")
                   VALUES ($1, 1, $2, $3, $4, $5::jsonb, $6, $7) RETURNING _id"#,
            )
            .bind(id)
            .bind(project.id)
            .bind(project.monitor)
            .bind(project.monitor_status)
            .bind(log)
            .bind(starts_at)
            .bind(deleted_at)
            .fetch_one(pool)
            .await
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Reading what Postgres keeps
// ---------------------------------------------------------------------------------------------

/// A row's check, as Postgres keeps it now.
async fn check_of(
    pool: &PgPool,
    table: StoredLogTable,
    id: Uuid,
) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{}" FROM "{}" WHERE _id = $1"#,
        table.column(),
        table.name()
    )))
    .bind(id)
    .fetch_one(pool)
    .await
}

/// What says whether a row was written: its row version (xmin), "updatedAt" and "version".
type Written = (String, String, i32);

/// Every row of every table that keeps a check, with what says whether it was written.
async fn every_row(pool: &PgPool) -> Result<BTreeMap<(String, Uuid), Written>, sqlx::Error> {
    let mut rows = BTreeMap::new();
    for table in STORED_LOG_TABLES {
        let found: Vec<(Uuid, String, String, i32)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT _id, xmin::text, "updatedAt"::text, version FROM "{}""#,
            table.name()
        )))
        .fetch_all(pool)
        .await?;
        for (id, xmin, updated_at, version) in found {
            rows.insert((table.name().to_string(), id), (xmin, updated_at, version));
        }
    }
    Ok(rows)
}

/// The `DataMigrations` rows a walk wrote, by name.
async fn done_markers(pool: &PgPool, prefix: &str) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT name FROM "DataMigrations"
           WHERE starts_with(name, $1) AND executed AND "deletedAt" IS NULL
           ORDER BY name"#,
    )
    .bind(prefix)
    .fetch_all(pool)
    .await
}

/// The marker names of `tables`, in name order.
fn markers(prefix: &str, tables: &[StoredLogTable]) -> Vec<String> {
    let mut names: Vec<String> = tables
        .iter()
        .map(|table| format!("{prefix}{}", table.name()))
        .collect();
    names.sort();
    names
}

/// A run of `job_name` as the worker starts one: its first attempt, with an empty report.
fn context(job_name: &str) -> Result<WorkerJobContext, Failure> {
    let spec = find_job_spec(job_name, false).ok_or("the catalog has the job")?;
    Ok(WorkerJobContext::new(
        job_name,
        spec.queue,
        json!({}),
        JobDeadline::none(),
    ))
}

async fn set_full_check_retention(pool: &PgPool, days: Option<i32>) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" (_id, version, "fullCheckRetentionInDays")
           VALUES ('00000000-0000-0000-0000-000000000000', 1, $1)
           ON CONFLICT (_id) DO UPDATE SET "fullCheckRetentionInDays" = EXCLUDED."fullCheckRetentionInDays""#,
    )
    .bind(days)
    .execute(pool)
    .await?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// The checks a state change kept
// ---------------------------------------------------------------------------------------------

/// Base64 of random bytes: what a PNG is to Postgres's compression.
fn noise(bytes: usize) -> String {
    let mut raw = vec![0_u8; bytes * 3 / 4 + 3];
    rand::thread_rng().fill_bytes(&mut raw);
    let mut text = BASE64.encode(raw);
    text.truncate(bytes);
    text
}

fn monitor_id() -> Value {
    json!({ "_type": "ObjectID", "value": Uuid::new_v4().to_string() })
}

/// A Synthetic monitor's check, as a state change kept it before #6903: two runs, the first
/// with two screenshots of `screenshot_bytes` each.
fn synthetic_log(screenshot_bytes: usize) -> Value {
    json!({
        "monitorId": monitor_id(),
        "isOnline": false,
        "failureCause": "The checkout page did not load.",
        "monitoredAt": { "_type": "DateTime", "value": "2026-11-01T10:00:00.000Z" },
        "syntheticMonitorResponse": [
            {
                "browserType": "Chromium",
                "screenSizeType": "Desktop",
                "executionTimeInMS": 5120,
                "logMessages": ["Opened https://shop.example.com", "Clicked Checkout"],
                "scriptError": "Timeout 30000ms exceeded.",
                "result": { "step": "checkout", "ok": false, "total": 129.95 },
                "capturedMetrics": [{ "name": "checkout.load", "value": 5120 }],
                "screenshots": {
                    "checkout-page": noise(screenshot_bytes),
                    "after-click": noise(screenshot_bytes),
                },
            },
            {
                "browserType": "Firefox",
                "screenSizeType": "Mobile",
                "executionTimeInMS": 4870,
                "logMessages": ["Opened https://shop.example.com"],
                "result": null,
                "capturedMetrics": [],
            },
        ],
    })
}

/// `synthetic_log`'s check as it is kept once its screenshots are cleared: the first run
/// without them, saying so; everything else as it was.
fn without_screenshots(log: &Value) -> Result<Value, Failure> {
    let mut kept = log.clone();
    let run = kept
        .pointer_mut("/syntheticMonitorResponse/0")
        .and_then(Value::as_object_mut)
        .ok_or("the first run")?;
    run.remove("screenshots")
        .ok_or("the first run's screenshots")?;
    run.insert("areScreenshotsOmitted".to_string(), json!(true));
    Ok(kept)
}

/// A Synthetic monitor's check of 16 KB without a screenshot: its runs' log messages.
fn synthetic_log_without_screenshots() -> Value {
    json!({
        "monitorId": monitor_id(),
        "isOnline": true,
        "syntheticMonitorResponse": [{
            "browserType": "Chromium",
            "logMessages": [noise(8 * 1024), noise(8 * 1024)],
            "screenshots": {},
        }],
    })
}

/// A Custom Code monitor's check whose script returned a key of its own named screenshots.
fn script_log_with_its_own_screenshots() -> Value {
    json!({
        "monitorId": monitor_id(),
        "isOnline": false,
        "customCodeMonitorResponse": {
            "result": { "screenshots": { "home": noise(16 * 1024) } },
            "logMessages": ["Ran the script"],
        },
    })
}

/// A grouped Metrics monitor's whole evaluation, as its alerts, incidents and status changes
/// kept it before #9189: every series of `series`, its points and its group.
fn grouped_check(series: usize) -> Value {
    let breakdown: Vec<Value> = (0..series)
        .map(|n| {
            json!({
                "fingerprint": format!("fp-{n}"),
                "labels": { "host": format!("web-{n}") },
                "isMatch": n % 7 == 0,
                "aggregatedResults": [{ "value": n, "points": noise(1024) }],
                "arrivals": [{ "count": n }],
            })
        })
        .collect();
    let groups: Vec<Value> = (0..series)
        .map(|n| json!({ "fingerprint": format!("fp-{n}"), "status": "Offline", "detail": noise(512) }))
        .collect();
    json!({
        "monitorId": monitor_id(),
        "isOnline": false,
        "evaluationSummary": { "criteriaMet": "CPU above 90%", "events": [] },
        "seriesBreakdown": breakdown,
        "groupBreakdown": groups,
        "metricResult": [{ "series": series, "points": noise(64 * 1024) }],
        "metricResultArrivals": [{ "points": noise(16 * 1024) }],
    })
}

/// The markers of a check trimmed by the oversized walk.
fn trimmed_by_cleanup() -> Value {
    json!({
        "note": TRIMMED_BY_CLEANUP_NOTE,
        "trimmedFields": ["groupBreakdown", "metricResult", "metricResultArrivals", "seriesBreakdown"],
    })
}

/// What a record about `fingerprint` keeps of `check`: the evaluation's small fields, that
/// series' entry of each list, its points and arrivals, and the evaluation's size.
fn kept_for_series(check: &Value, fingerprint: &str, series: usize) -> Result<Value, Failure> {
    let entry = |list: &str| {
        check[list]
            .as_array()
            .and_then(|entries| {
                entries
                    .iter()
                    .find(|entry| entry["fingerprint"] == fingerprint)
            })
            .cloned()
            .ok_or(format!("{list} has {fingerprint}"))
    };
    let own = entry("seriesBreakdown")?;
    Ok(json!({
        "monitorId": check["monitorId"],
        "isOnline": false,
        "evaluationSummary": check["evaluationSummary"],
        "seriesBreakdown": [own],
        "groupBreakdown": [entry("groupBreakdown")?],
        "metricResult": own["aggregatedResults"],
        "metricResultArrivals": own["arrivals"],
        "evidenceScope": { "seriesFingerprint": fingerprint, "seriesInEvaluation": series },
        "isEvidenceTruncated": true,
        TRIMMED_BY_CLEANUP_FIELD: trimmed_by_cleanup(),
    }))
}

/// What a record about the whole monitor keeps of `check`: its small fields alone.
fn kept_for_monitor(check: &Value) -> Value {
    json!({
        "monitorId": check["monitorId"],
        "isOnline": false,
        "evaluationSummary": check["evaluationSummary"],
        "isEvidenceTruncated": true,
        TRIMMED_BY_CLEANUP_FIELD: trimmed_by_cleanup(),
    })
}

/// A Website monitor's check: its evaluation summary, its small fields and a response body
/// of `body_bytes`.
fn website_check(body_bytes: usize) -> Value {
    json!({
        "monitorId": monitor_id(),
        "isOnline": false,
        "evaluationSummary": {
            "criteriaMet": "Response status code is 500",
            "events": [{ "type": "criteria-met", "message": "The status code was 500." }],
        },
        "responseCode": 500,
        "responseTimeInMs": 1200,
        "responseHeaders": { "content-type": "text/html" },
        "responseBody": noise(body_bytes),
    })
}

/// `website_check`'s check trimmed to its summary after `days` days: the body gone.
fn kept_after(check: &Value, days: i64) -> Result<Value, Failure> {
    let mut kept = check.clone();
    let fields = kept.as_object_mut().ok_or("a check is an object")?;
    fields.remove("responseBody").ok_or("the body")?;
    fields.insert("isEvidenceTruncated".to_string(), json!(true));
    fields.insert(
        TRIMMED_FOR_AGE_FIELD.to_string(),
        json!({
            "note": TRIMMED_FOR_AGE_NOTE,
            "keptInFullForDays": days,
            "removedFields": ["responseBody"],
        }),
    );
    Ok(kept)
}

// ---------------------------------------------------------------------------------------------
// Monitor:ClearStoredLogScreenshots
// ---------------------------------------------------------------------------------------------

/// A log with screenshots loses only them, in every table, deleted rows too; every other row
/// is not written at all - not its log, not "updatedAt", not "version", not even a new row
/// version: a log without screenshots, one stored under 4 KB, a Custom Code script's own
/// screenshots key, a row without a log. Each table's walk reaches its end and is marked done;
/// a second run writes nothing, and a table whose marker is gone is walked again, alone.
#[tokio::test]
async fn screenshots_leave_the_stored_logs_and_nothing_else_is_written() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let project = project(&pool).await?;

    let mut cleared = Vec::new();
    for table in STORED_LOG_TABLES {
        for is_deleted in [false, true] {
            let log = synthetic_log(16 * 1024);
            let row = Row {
                is_deleted,
                ..Row::keeping(log.clone())
            };
            cleared.push((
                table,
                write(&pool, &project, table, row).await?,
                without_screenshots(&log)?,
            ));
        }
        for log in [
            synthetic_log_without_screenshots(),
            synthetic_log(64),
            script_log_with_its_own_screenshots(),
        ] {
            write(&pool, &project, table, Row::keeping(log)).await?;
        }
        write(&pool, &project, table, Row::default()).await?;
    }
    let before = every_row(&pool).await?;

    let result = run_job(&deps, CLEAR, JobDeadline::none()).await?;
    assert_eq!(result.records_processed, 10, "{}", result.summary);
    assert!(
        result.summary.starts_with(
            "Stored log screenshots: cleared the Synthetic monitor screenshots kept in 10 stored logs ("
        ),
        "{}",
        result.summary
    );
    assert!(
        result.summary.ends_with(
            "IncidentStateTimeline, AlertStateTimeline, Alert, Incident, MonitorStatusTimeline are done and not read again."
        ),
        "{}",
        result.summary
    );
    for (table, id, kept) in &cleared {
        assert_eq!(
            check_of(&pool, *table, *id).await?.as_ref(),
            Some(kept),
            "{table} {id}"
        );
    }
    let after = every_row(&pool).await?;
    for (key, (xmin, updated_at, version)) in &before {
        let (xmin_now, updated_at_now, version_now) = after.get(key).ok_or("the row is there")?;
        assert_eq!(
            (updated_at_now, version_now),
            (updated_at, version),
            "{key:?}"
        );
        let is_cleared = cleared
            .iter()
            .any(|(table, id, _)| (table.name(), *id) == (key.0.as_str(), key.1));
        if !is_cleared {
            assert_eq!(xmin_now, xmin, "{key:?} was written");
        }
    }
    assert_eq!(
        done_markers(&pool, CLEARED_MARKER).await?,
        markers(CLEARED_MARKER, &STORED_LOG_TABLES)
    );

    // Every table is done: a run reads the markers, and nothing else.
    let again = run_job(&deps, CLEAR, JobDeadline::none()).await?;
    assert_eq!(again.records_processed, 0);
    assert_eq!(
        again.summary,
        "Stored log screenshots: every table is done."
    );
    assert_eq!(every_row(&pool).await?, after);

    // A table whose marker is gone is walked again, alone.
    sqlx::query(r#"DELETE FROM "DataMigrations" WHERE name = $1"#)
        .bind(format!("{CLEARED_MARKER}Alert"))
        .execute(&pool)
        .await?;
    let log = synthetic_log(16 * 1024);
    let since = write(
        &pool,
        &project,
        StoredLogTable::Alert,
        Row::keeping(log.clone()),
    )
    .await?;
    let walked_again = run_job(&deps, CLEAR, JobDeadline::none()).await?;
    assert_eq!(walked_again.records_processed, 1);
    assert!(
        walked_again
            .summary
            .ends_with("Alert is done and not read again."),
        "{}",
        walked_again.summary
    );
    assert_eq!(
        check_of(&pool, StoredLogTable::Alert, since).await?,
        Some(without_screenshots(&log)?)
    );
    assert_eq!(
        done_markers(&pool, CLEARED_MARKER).await?,
        markers(CLEARED_MARKER, &STORED_LOG_TABLES)
    );
    Ok(())
}

/// A row whose lock is held is not waited on past the lock timeout: the run clears the rest,
/// keeps where its walk got to and ends failed; the next run starts there, clears that row and
/// marks the table done.
#[tokio::test]
async fn a_locked_row_fails_the_run_and_the_next_run_resumes_where_the_walk_got_to() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, cache) = deps(&pool, Vec::new());
    let project = project(&pool).await?;
    let table = StoredLogTable::MonitorStatusTimeline;
    let mut rows = Vec::new();
    for n in 1..=3 {
        let log = synthetic_log(16 * 1024);
        let id = Uuid::parse_str(&format!("00000000-0000-4000-8000-{n:012}"))?;
        let row = Row {
            id: Some(id),
            ..Row::keeping(log.clone())
        };
        write(&pool, &project, table, row).await?;
        rows.push((id, log));
    }
    let limits = StoredCheckLimits {
        lock_timeout_ms: 200,
        ..StoredCheckLimits::default()
    };

    let mut holder = pool.begin().await?;
    sqlx::query(r#"SELECT 1 FROM "MonitorStatusTimeline" WHERE _id = $1 FOR UPDATE"#)
        .bind(rows[1].0)
        .execute(&mut *holder)
        .await?;
    let ctx = context(CLEAR)?;
    let first = clear_stored_log_screenshots(&deps, &ctx, &limits).await?;
    holder.rollback().await?;

    assert_eq!(first.records_processed, 2, "{}", first.summary);
    assert!(
        first
            .summary
            .contains("1 row failed and is tried again next run"),
        "{}",
        first.summary
    );
    let failure = ctx.report.into_failure().ok_or("the run ends failed")?;
    assert_eq!(failure.message, "1 of 3 stored logs failed");
    assert_eq!(
        check_of(&pool, table, rows[0].0).await?,
        Some(without_screenshots(&rows[0].1)?)
    );
    assert_eq!(
        check_of(&pool, table, rows[1].0).await?,
        Some(rows[1].1.clone())
    );
    assert_eq!(
        check_of(&pool, table, rows[2].0).await?,
        Some(without_screenshots(&rows[2].1)?)
    );
    // The walk keeps the last row before the one that failed, and the table is not done.
    assert_eq!(
        cache
            .get("clear-stored-log-screenshots-MonitorStatusTimeline")
            .await?,
        Some(rows[0].0.to_string())
    );
    let others: Vec<StoredLogTable> = STORED_LOG_TABLES
        .into_iter()
        .filter(|other| *other != table)
        .collect();
    assert_eq!(
        done_markers(&pool, CLEARED_MARKER).await?,
        markers(CLEARED_MARKER, &others)
    );

    let ctx = context(CLEAR)?;
    let second = clear_stored_log_screenshots(&deps, &ctx, &limits).await?;
    assert!(ctx.report.into_failure().is_none(), "{}", second.summary);
    assert_eq!(second.records_processed, 1, "{}", second.summary);
    assert_eq!(
        check_of(&pool, table, rows[1].0).await?,
        Some(without_screenshots(&rows[1].1)?)
    );
    assert_eq!(
        done_markers(&pool, CLEARED_MARKER).await?,
        markers(CLEARED_MARKER, &STORED_LOG_TABLES)
    );
    assert_eq!(
        cache
            .get("clear-stored-log-screenshots-MonitorStatusTimeline")
            .await?,
        None
    );
    Ok(())
}

/// A log with screenshots stored too big to read here has its runs' screenshots cleared by
/// Postgres, to what the walk would leave; one keeping them deeper is left as it is. Neither
/// is a failure: the table is done.
#[tokio::test]
async fn a_log_too_big_to_read_is_cleared_by_postgres_and_one_keeping_them_deeper_is_left(
) -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let project = project(&pool).await?;
    let table = StoredLogTable::Incident;
    let top_level = synthetic_log(16 * 1024);
    let cleared = write(&pool, &project, table, Row::keeping(top_level.clone())).await?;
    let deeper = json!({ "previousCheck": synthetic_log(16 * 1024) });
    let left = write(&pool, &project, table, Row::keeping(deeper.clone())).await?;
    let limits = StoredCheckLimits {
        read_max_stored_bytes: 1024,
        ..StoredCheckLimits::default()
    };

    let summary = run_stored_log_screenshots(&deps, &JobDeadline::none(), &limits).await?;
    assert_eq!(summary.rows_read, 0, "{summary:?}");
    assert_eq!(summary.rows_cleared, 1, "{summary:?}");
    assert_eq!(summary.rows_too_big_to_read, 1, "{summary:?}");
    assert_eq!(summary.failed_rows, 0, "{summary:?}");
    assert_eq!(
        check_of(&pool, table, cleared).await?,
        Some(without_screenshots(&top_level)?)
    );
    assert_eq!(check_of(&pool, table, left).await?, Some(deeper));
    assert_eq!(
        done_markers(&pool, CLEARED_MARKER).await?,
        markers(CLEARED_MARKER, &STORED_LOG_TABLES)
    );
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Monitor:TrimOversizedStoredChecks
// ---------------------------------------------------------------------------------------------

/// A grouped monitor's check of 256 KB or more keeps, for a record about one series, that
/// series' entry, points and arrivals, and the evaluation's small fields; for a record about
/// the whole monitor, its small fields alone; both say they were trimmed. A smaller check is
/// not written. Every table is marked done, and a second run reads only that.
#[tokio::test]
async fn an_oversized_check_keeps_its_own_series_and_small_fields() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let project = project(&pool).await?;
    let series = 200;

    let mut trimmed = Vec::new();
    for (table, about) in [
        (StoredLogTable::Alert, Some("fp-7")),
        (StoredLogTable::AlertStateTimeline, Some("fp-14")),
        (StoredLogTable::IncidentStateTimeline, Some("fp-3")),
        (StoredLogTable::Incident, Some("__all__")),
        (StoredLogTable::MonitorStatusTimeline, None),
    ] {
        let check = grouped_check(series);
        let kept = match about {
            Some(fingerprint) if fingerprint != "__all__" => {
                kept_for_series(&check, fingerprint, series)?
            }
            _ => kept_for_monitor(&check),
        };
        let row = Row {
            series: about,
            ..Row::keeping(check)
        };
        trimmed.push((table, write(&pool, &project, table, row).await?, kept));
    }
    let small = grouped_check(20);
    let untouched = write(
        &pool,
        &project,
        StoredLogTable::MonitorStatusTimeline,
        Row::keeping(small.clone()),
    )
    .await?;
    let before = every_row(&pool).await?;

    let result = run_job(&deps, OVERSIZED, JobDeadline::none()).await?;
    assert_eq!(result.records_processed, 5, "{}", result.summary);
    assert!(
        result
            .summary
            .starts_with("Oversized stored checks: trimmed 5 oversized stored checks ("),
        "{}",
        result.summary
    );
    for (table, id, kept) in &trimmed {
        assert_eq!(
            check_of(&pool, *table, *id).await?.as_ref(),
            Some(kept),
            "{table} {id}"
        );
    }
    assert_eq!(
        check_of(&pool, StoredLogTable::MonitorStatusTimeline, untouched).await?,
        Some(small)
    );
    let after = every_row(&pool).await?;
    for (key, (xmin, updated_at, version)) in &before {
        let (xmin_now, updated_at_now, version_now) = after.get(key).ok_or("the row is there")?;
        assert_eq!(
            (updated_at_now, version_now),
            (updated_at, version),
            "{key:?}"
        );
        let is_trimmed = trimmed
            .iter()
            .any(|(table, id, _)| (table.name(), *id) == (key.0.as_str(), key.1));
        if !is_trimmed {
            assert_eq!(xmin_now, xmin, "{key:?} was written");
        }
    }
    assert_eq!(
        done_markers(&pool, OVERSIZED_MARKER).await?,
        markers(OVERSIZED_MARKER, &STORED_LOG_TABLES)
    );

    let again = run_job(&deps, OVERSIZED, JobDeadline::none()).await?;
    assert_eq!(
        again.summary,
        "Oversized stored checks: every table is done."
    );
    assert_eq!(every_row(&pool).await?, after);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Monitor:TrimAgedStoredChecks
// ---------------------------------------------------------------------------------------------

/// A check kept in full past the server's length (here 30 days, Admin Dashboard > Settings >
/// Data Retention) keeps its evaluation summary and its small fields, and says what went and
/// after how long; a newer one, and one too small to trim, are not written. The next run
/// starts where this one stopped and writes nothing.
#[tokio::test]
async fn a_check_kept_past_the_servers_length_is_trimmed_to_its_summary() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let project = project(&pool).await?;
    set_full_check_retention(&pool, Some(30)).await?;

    let mut trimmed = Vec::new();
    for table in STORED_LOG_TABLES {
        let check = website_check(24 * 1024);
        let row = Row {
            days_ago: 40,
            ..Row::keeping(check.clone())
        };
        trimmed.push((
            table,
            write(&pool, &project, table, row).await?,
            kept_after(&check, 30)?,
        ));
    }
    let newer = website_check(24 * 1024);
    let newer_id = write(
        &pool,
        &project,
        StoredLogTable::MonitorStatusTimeline,
        Row {
            days_ago: 10,
            ..Row::keeping(newer.clone())
        },
    )
    .await?;
    let small = website_check(1024);
    let small_id = write(
        &pool,
        &project,
        StoredLogTable::MonitorStatusTimeline,
        Row {
            days_ago: 40,
            ..Row::keeping(small.clone())
        },
    )
    .await?;
    let before = every_row(&pool).await?;

    let result = run_job(&deps, AGED, JobDeadline::none()).await?;
    assert_eq!(result.records_processed, 5, "{}", result.summary);
    assert!(
        result.summary.starts_with(
            "Aged stored checks: trimmed 5 stored checks older than 30 days to their summary ("
        ),
        "{}",
        result.summary
    );
    for (table, id, kept) in &trimmed {
        assert_eq!(
            check_of(&pool, *table, *id).await?.as_ref(),
            Some(kept),
            "{table} {id}"
        );
    }
    assert_eq!(
        check_of(&pool, StoredLogTable::MonitorStatusTimeline, newer_id).await?,
        Some(newer)
    );
    assert_eq!(
        check_of(&pool, StoredLogTable::MonitorStatusTimeline, small_id).await?,
        Some(small)
    );
    let after = every_row(&pool).await?;
    for (key, (xmin, updated_at, version)) in &before {
        let (xmin_now, updated_at_now, version_now) = after.get(key).ok_or("the row is there")?;
        assert_eq!(
            (updated_at_now, version_now),
            (updated_at, version),
            "{key:?}"
        );
        let is_trimmed = trimmed
            .iter()
            .any(|(table, id, _)| (table.name(), *id) == (key.0.as_str(), key.1));
        if !is_trimmed {
            assert_eq!(xmin_now, xmin, "{key:?} was written");
        }
    }

    let again = run_job(&deps, AGED, JobDeadline::none()).await?;
    assert_eq!(again.records_processed, 0);
    assert_eq!(again.summary, "Aged stored checks: nothing to trim.");
    assert_eq!(every_row(&pool).await?, after);
    Ok(())
}

/// Forever (an empty length) keeps every check in full; a length shorter than the shortest
/// choice is read as that choice, 30 days.
#[tokio::test]
async fn forever_keeps_every_check_in_full_and_a_shorter_length_is_read_as_30_days() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let project = project(&pool).await?;
    let table = StoredLogTable::AlertStateTimeline;
    let old = website_check(24 * 1024);
    let old_id = write(
        &pool,
        &project,
        table,
        Row {
            days_ago: 40,
            ..Row::keeping(old.clone())
        },
    )
    .await?;
    let recent = website_check(24 * 1024);
    let recent_id = write(
        &pool,
        &project,
        table,
        Row {
            days_ago: 20,
            ..Row::keeping(recent.clone())
        },
    )
    .await?;

    set_full_check_retention(&pool, None).await?;
    let forever = run_job(&deps, AGED, JobDeadline::none()).await?;
    assert_eq!(
        forever.summary,
        "Aged stored checks: every check is kept in full."
    );
    assert_eq!(check_of(&pool, table, old_id).await?, Some(old.clone()));

    set_full_check_retention(&pool, Some(10)).await?;
    let shorter = run_job(&deps, AGED, JobDeadline::none()).await?;
    assert_eq!(shorter.records_processed, 1, "{}", shorter.summary);
    assert_eq!(
        check_of(&pool, table, old_id).await?,
        Some(kept_after(&old, 30)?)
    );
    assert_eq!(check_of(&pool, table, recent_id).await?, Some(recent));
    Ok(())
}

/// OneUptime Cloud keeps a check in full for its own 90 days, whatever the settings say.
#[tokio::test]
async fn oneuptime_cloud_keeps_a_check_in_full_for_90_days() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let deps = deps.with_billing_enabled(true);
    let project = project(&pool).await?;
    set_full_check_retention(&pool, Some(30)).await?;
    let table = StoredLogTable::Incident;
    let kept_in_full = website_check(24 * 1024);
    let kept_id = write(
        &pool,
        &project,
        table,
        Row {
            days_ago: 40,
            ..Row::keeping(kept_in_full.clone())
        },
    )
    .await?;
    let old = website_check(24 * 1024);
    let old_id = write(
        &pool,
        &project,
        table,
        Row {
            days_ago: 100,
            ..Row::keeping(old.clone())
        },
    )
    .await?;

    let result = run_job(&deps, AGED, JobDeadline::none()).await?;
    assert!(
        result.summary.starts_with(
            "Aged stored checks: trimmed 1 stored check older than 90 days to their summary ("
        ),
        "{}",
        result.summary
    );
    assert_eq!(
        check_of(&pool, table, old_id).await?,
        Some(kept_after(&old, 90)?)
    );
    assert_eq!(check_of(&pool, table, kept_id).await?, Some(kept_in_full));
    Ok(())
}
