//! What `Slo:EvaluateSlos` leaves behind, read as its readers read it (#14514): run through
//! the executors the worker composes (`ou-workers`', then this crate's, which takes the job
//! over by name) against live PostgreSQL and ClickHouse databases of the test's own.
//!
//! - The `SloHistory` series the SLO's charts, burn-down and dashboard widget read, under
//!   the names those readers ask for (`sli.percent`, `error.budget.remaining.percent`,
//!   `burn.rate`), aggregated as the Dashboard aggregates them.
//! - The `oneuptime.slo.*` metric rows, tagged with the SLO's id, name, project and labels,
//!   each listed in the project's metric catalog with its description and unit; a request
//!   SLI posts no budget in seconds, and a guard posts the target alone.

use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, parse_datetime_value,
    wire_value_to_f64, ChParamType, ClickHouseBaseline, ClickHouseClient, ClickHouseConfig,
    ClusterTarget, QuerySettings, Statement,
};
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::public_dashboard::get_slo_history_metric_name;
use ou_domain_platform::slo_metrics::{
    SLO_BURN_RATE_METRIC, SLO_ERROR_BUDGET_REMAINING_PERCENT_METRIC,
    SLO_ERROR_BUDGET_REMAINING_SECONDS_METRIC, SLO_METRICS, SLO_SLI_PERCENT_METRIC,
    SLO_STATUS_METRIC, SLO_TARGET_PERCENT_METRIC,
};
use ou_testkit::TestClickHouseDatabase;
use ou_workers::catalog::{find_job_spec, JobExecutionResult};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::{ExecutorDeps, WorkerRuntime};
use serde_json::json;
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const JOB: &str = "Slo:EvaluateSlos";

/// The baseline's tables the job reads and writes, created as the baseline creates them.
const CLICKHOUSE_TABLES: [&str; 6] = [
    "MetricItemV3Local",
    "SloHistoryLocal",
    "SpanItemV3Local",
    "MetricItemV3",
    "SloHistory",
    "SpanItemV3",
];

/// A ClickHouse database of the test's own, holding the embedded baseline's tables the job
/// touches (the whole baseline is some 140 statements on the shared test cluster).
async fn fresh_ch() -> TestResult<Option<(TestClickHouseDatabase, ClickHouseClient)>> {
    let Some(db) = TestClickHouseDatabase::reserve()? else {
        return Ok(None);
    };
    let server = db.server();
    let mut config = ClickHouseConfig::new(&server.base_url);
    config.database = db.database().to_string();
    config.username = server.username.clone();
    config.password = server.password.clone();
    let ch = ClickHouseClient::new(config)?;
    let target = ClusterTarget::new(db.database(), "oneuptime", None)?;
    ch.execute_on_server(&format!(
        "CREATE DATABASE IF NOT EXISTS `{}` ON CLUSTER 'oneuptime'",
        db.database()
    ))
    .await?;
    for object in ClickHouseBaseline::embedded()?
        .objects()
        .iter()
        .filter(|object| CLICKHOUSE_TABLES.contains(&object.name()))
    {
        ch.execute_on_server(&target.render(object)).await?;
    }
    Ok(Some((db, ch)))
}

fn deps_for(pool: &PgPool, ch: &ClickHouseClient) -> ExecutorDeps {
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: PgHookRegistry::new(),
            ..PgServiceConfig::default()
        },
    ));
    ExecutorDeps::new(
        pool.clone(),
        service,
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone())
}

/// Runs the job as the worker does: `ou-workers`' executors, then this crate's.
async fn run_job(deps: &ExecutorDeps) -> TestResult<JobExecutionResult> {
    let (stub, mut registry) = WorkerRuntime::default_in_memory_executors();
    ou_workers::register_executors(&mut registry, deps);
    ou_domain_platform::register_executors(&mut registry, deps);
    let spec = find_job_spec(JOB, false).ok_or("the catalog has the job")?;
    let ctx = WorkerJobContext::new(JOB, spec.queue, json!({}), JobDeadline::none());
    let result = registry.resolve(spec).execute(spec, &ctx).await?;
    assert_eq!(stub.execution_count(JOB), 0, "{JOB} ran the stub");
    Ok(result)
}

async fn seed_project(pool: &PgPool) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'SLO outputs', $2, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(format!("slo-outputs-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_label(pool: &PgPool, project_id: Uuid, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color",
                                "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, '#000000', 'System', NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(format!("label-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

/// The project's monitor statuses: Operational and Offline.
async fn seed_monitor_statuses(pool: &PgPool, project_id: Uuid) -> TestResult<(Uuid, Uuid)> {
    let (operational, offline) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" (
               "_id", "version", "projectId", "name", "slug", "color", "isOperationalState",
               "isOfflineState", "priority", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES
           ($1, 1, $3, 'Operational', 'operational', '#22c55e', true, false, 1, 'System', NOW(), NOW()),
           ($2, 1, $3, 'Offline', 'offline', '#ef4444', false, true, 2, 'System', NOW(), NOW())"#,
    )
    .bind(operational)
    .bind(offline)
    .bind(project_id)
    .execute(pool)
    .await?;
    Ok((operational, offline))
}

/// A monitor up for 23 hours and down for the last one, as its status timeline says.
async fn seed_monitor_down_for_the_last_hour(
    pool: &PgPool,
    project_id: Uuid,
    (operational, offline): (Uuid, Uuid),
    now: DateTime<Utc>,
) -> TestResult<Uuid> {
    let monitor_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" (
               "_id", "version", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Checkout API', $3, 'Website', $4, 'System', NOW(), NOW())"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(format!("mon-{}", monitor_id.simple()))
    .bind(offline)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatusTimeline" (
               "_id", "version", "projectId", "monitorId", "monitorStatusId",
               "startsAt", "endsAt", "isMonitoringOff", "isOwnerNotified",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES
           ($1, 1, $3, $4, $5, $7, $8, false, true, 'System', NOW(), NOW()),
           ($2, 1, $3, $4, $6, $8, NULL, false, true, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(monitor_id)
    .bind(operational)
    .bind(offline)
    .bind(now - Duration::hours(24))
    .bind(now - Duration::hours(1))
    .execute(pool)
    .await?;
    Ok(monitor_id)
}

/// An enabled SLO, never evaluated, of `sli_type` with a 99% target over a 1-day window.
async fn seed_slo(pool: &PgPool, project_id: Uuid, name: &str, sli_type: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjective" (
               "_id", "version", "projectId", "name", "slug", "sliType", "targetPercentage",
               "windowType", "windowDays", "isEnabled", "atRiskThresholdPercentage",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4, $5, 99.0, 'Rolling', 1, true, 20, 'System', NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(format!("slo-{}", id.simple()))
    .bind(sli_type)
    .execute(pool)
    .await?;
    Ok(id)
}

/// One `SloHistory` series as the Dashboard reads it (`useSloHistorySeries`: the
/// `/aggregate` endpoint, Avg of `value` by bucket over the window, oldest first),
/// selected by the name the reader maps the widget's metric to.
async fn history_series(
    ch: &ClickHouseClient,
    project_id: Uuid,
    slo_id: Uuid,
    widget_metric: &str,
    now: DateTime<Utc>,
) -> TestResult<Vec<(DateTime<Utc>, f64)>> {
    let mut stmt = Statement::from_sql(
        "SELECT toStartOfInterval(bucketStart, INTERVAL 5 MINUTE) AS timestamp, avg(value) AS value FROM ",
    );
    stmt.push_identifier(ch.database());
    stmt.push_sql(".SloHistory WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND sloId = ");
    stmt.push_param(ChParamType::String, slo_id.to_string());
    stmt.push_sql(" AND metricName = ");
    stmt.push_param(
        ChParamType::String,
        get_slo_history_metric_name(widget_metric).to_string(),
    );
    stmt.push_sql(" AND bucketStart >= ");
    stmt.push_param(
        ChParamType::DateTime,
        format_clickhouse_datetime(now - Duration::hours(1)),
    );
    stmt.push_sql(" AND bucketStart <= ");
    stmt.push_param(
        ChParamType::DateTime,
        format_clickhouse_datetime(now + Duration::hours(1)),
    );
    stmt.push_sql(" GROUP BY timestamp ORDER BY timestamp ASC");
    let rows = ch
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let mut points = Vec::new();
    for row in rows {
        let at = row
            .get("timestamp")
            .and_then(|v| parse_datetime_value(v).ok())
            .ok_or("a bucket")?;
        let value = row
            .get("value")
            .and_then(|v| wire_value_to_f64(v, "value").ok())
            .ok_or("a value")?;
        points.push((at, value));
    }
    Ok(points)
}

/// One `oneuptime.slo.*` row as stored.
#[derive(Debug)]
struct MetricRow {
    value: f64,
    entity_type: String,
    point_type: String,
    attributes: BTreeMap<String, String>,
}

/// The SLO's metric rows by name, as the SLO Metrics page filters them (`sloId`).
async fn slo_metric_rows(
    ch: &ClickHouseClient,
    project_id: Uuid,
    slo_id: Uuid,
) -> TestResult<BTreeMap<String, Vec<MetricRow>>> {
    let mut stmt = Statement::from_sql(
        "SELECT name, value, primaryEntityType, metricPointType, attributes FROM ",
    );
    stmt.push_identifier(ch.database());
    stmt.push_sql(".MetricItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND primaryEntityId = ");
    stmt.push_param(ChParamType::String, slo_id.to_string());
    stmt.push_sql(" AND attributes['sloId'] = ");
    stmt.push_param(ChParamType::String, slo_id.to_string());
    stmt.push_sql(" AND startsWith(name, 'oneuptime.slo.')");
    let rows = ch
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let mut by_name: BTreeMap<String, Vec<MetricRow>> = BTreeMap::new();
    for row in rows {
        let name = row["name"].as_str().ok_or("a name")?.to_string();
        let attributes = row["attributes"]
            .as_object()
            .map(|map| {
                map.iter()
                    .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string()))
                    .collect()
            })
            .unwrap_or_default();
        by_name.entry(name).or_default().push(MetricRow {
            value: wire_value_to_f64(&row["value"], "value")?,
            entity_type: row["primaryEntityType"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
            point_type: row["metricPointType"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
            attributes,
        });
    }
    Ok(by_name)
}

fn only<'a>(rows: &'a BTreeMap<String, Vec<MetricRow>>, name: &str) -> TestResult<&'a MetricRow> {
    match rows.get(name).map(Vec::as_slice) {
        Some([row]) => Ok(row),
        other => Err(format!("one {name} row, found {other:?}").into()),
    }
}

/// Within `tolerance` of `expected`: the job measures at its own clock, a moment after the
/// test's, while the monitor is still down.
fn near(actual: f64, expected: f64, tolerance: f64) -> bool {
    (actual - expected).abs() <= tolerance
}

fn close(actual: f64, expected: f64) -> bool {
    near(actual, expected, 0.05)
}

/// The measured path: an SLO down for an hour of its day writes its three history series
/// under the names the charts read and posts all six `oneuptime.slo.*` series, tagged and
/// catalogued; a request SLO posts no budget in seconds.
#[tokio::test]
async fn an_evaluation_writes_the_history_and_metrics_its_readers_read() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let deps = deps_for(&pool, &ch);
    let now = Utc::now();
    let project_id = seed_project(&pool).await?;
    let statuses = seed_monitor_statuses(&pool, project_id).await?;
    let monitor_id = seed_monitor_down_for_the_last_hour(&pool, project_id, statuses, now).await?;

    let slo_id = seed_slo(&pool, project_id, "Checkout availability", "Monitor Uptime").await?;
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveMonitor" ("serviceLevelObjectiveId", "monitorId")
           VALUES ($1, $2)"#,
    )
    .bind(slo_id)
    .bind(monitor_id)
    .execute(&pool)
    .await?;
    for label in ["team:payments", "Critical"] {
        let label_id = seed_label(&pool, project_id, label).await?;
        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjectiveLabel" ("serviceLevelObjectiveId", "labelId")
               VALUES ($1, $2)"#,
        )
        .bind(slo_id)
        .bind(label_id)
        .execute(&pool)
        .await?;
    }

    // A request SLO whose service served nine good requests and a failed one.
    let service_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug",
                                  "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Checkout service', $3, 'System', NOW(), NOW())"#,
    )
    .bind(service_id)
    .bind(project_id)
    .bind(format!("svc-{}", service_id.simple()))
    .execute(&pool)
    .await?;
    let request_slo_id =
        seed_slo(&pool, project_id, "Checkout requests", "Request Success").await?;
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveService" ("serviceLevelObjectiveId", "serviceId")
           VALUES ($1, $2)"#,
    )
    .bind(request_slo_id)
    .bind(service_id)
    .execute(&pool)
    .await?;
    let span_at = now - Duration::minutes(15);
    let mut spans = String::new();
    for i in 0..10 {
        spans.push_str(
            &json!({
                "_id": Uuid::new_v4().to_string(),
                "projectId": project_id.to_string(),
                "primaryEntityId": service_id.to_string(),
                "startTime": format_clickhouse_datetime64(span_at),
                "endTime": format_clickhouse_datetime64(span_at + Duration::milliseconds(50)),
                "startTimeUnixNano": span_at.timestamp_nanos_opt().unwrap_or(0) as u64,
                "endTimeUnixNano": (span_at + Duration::milliseconds(50)).timestamp_nanos_opt().unwrap_or(0) as u64,
                "durationUnixNano": 50_000_000i64,
                "traceId": Uuid::new_v4().simple().to_string(),
                "spanId": format!("{i:016x}"),
                "statusCode": if i == 0 { 2 } else { 1 },
                "isEntrySpan": true,
                "isRootSpan": true,
                "attributes": {},
                "retentionDate": format_clickhouse_datetime(now + Duration::days(30)),
                "createdAt": format_clickhouse_datetime(now),
            })
            .to_string(),
        );
        spans.push('\n');
    }
    ch.insert_json_each_row_bytes("SpanItemV3", spans.as_bytes())
        .await?;

    let result = run_job(&deps).await?;
    assert_eq!(result.records_processed, 2, "{}", result.summary);

    // 23 of 24 hours up against a 99% target: the budget (14.4 minutes) is overspent by
    // 45.6 minutes, and the last hour burned at 100x.
    let sli = history_series(&ch, project_id, slo_id, "SLI", now).await?;
    let budget = history_series(&ch, project_id, slo_id, "ErrorBudgetRemaining", now).await?;
    let burn = history_series(&ch, project_id, slo_id, "BurnRate", now).await?;
    assert_eq!(sli.len(), 1, "one SLI point: {sli:?}");
    assert!(close(sli[0].1, 95.8333), "SLI {sli:?}");
    assert_eq!(budget.len(), 1, "one budget point: {budget:?}");
    assert!(near(budget[0].1, -316.6667, 2.0), "budget {budget:?}");
    assert_eq!(burn.len(), 1, "one burn rate point: {burn:?}");
    assert!(close(burn[0].1, 100.0), "burn rate {burn:?}");

    let rows = slo_metric_rows(&ch, project_id, slo_id).await?;
    assert_eq!(
        rows.keys().map(String::as_str).collect::<Vec<_>>(),
        {
            let mut names: Vec<&str> = SLO_METRICS.iter().map(|m| m.name).collect();
            names.sort_unstable();
            names
        },
        "every series, once"
    );
    for (name, expected, tolerance) in [
        (SLO_SLI_PERCENT_METRIC, 95.8333, 0.05),
        (SLO_TARGET_PERCENT_METRIC, 99.0, 0.0),
        (SLO_ERROR_BUDGET_REMAINING_PERCENT_METRIC, -316.6667, 2.0),
        (SLO_ERROR_BUDGET_REMAINING_SECONDS_METRIC, -2736.0, 15.0),
        (SLO_BURN_RATE_METRIC, 100.0, 0.05),
        // Budget Exhausted.
        (SLO_STATUS_METRIC, 2.0, 0.0),
    ] {
        let row = only(&rows, name)?;
        assert!(
            near(row.value, expected, tolerance),
            "{name} = {}",
            row.value
        );
        assert_eq!(row.entity_type, "ServiceLevelObjective");
        assert_eq!(row.point_type, "Gauge");
        let expected_attributes: BTreeMap<String, String> = [
            ("sloId", slo_id.to_string()),
            ("projectId", project_id.to_string()),
            ("sloName", "Checkout availability".to_string()),
            ("oneuptime.label.team", "payments".to_string()),
            ("oneuptime.label.critical", "true".to_string()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        assert_eq!(row.attributes, expected_attributes, "{name} attributes");
    }

    // The catalog lists each series with its description and unit: the metric picker
    // reads it.
    let catalog: Vec<(String, Option<String>, Option<String>)> = sqlx::query(
        r#"SELECT "name", "description", "unit" FROM "MetricType"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "name""#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?
    .into_iter()
    .map(|r| (r.get("name"), r.get("description"), r.get("unit")))
    .collect();
    let mut expected_catalog: Vec<(String, Option<String>, Option<String>)> = SLO_METRICS
        .iter()
        .map(|m| {
            (
                m.name.to_string(),
                Some(m.description.to_string()),
                Some(m.unit.to_string()),
            )
        })
        .collect();
    expected_catalog.sort();
    assert_eq!(catalog, expected_catalog);

    // The request SLO: 9 of 10 requests good, its budget in requests, so no seconds.
    let request_rows = slo_metric_rows(&ch, project_id, request_slo_id).await?;
    assert!(close(
        only(&request_rows, SLO_SLI_PERCENT_METRIC)?.value,
        90.0
    ));
    assert!(
        !request_rows.contains_key(SLO_ERROR_BUDGET_REMAINING_SECONDS_METRIC),
        "a request SLI's budget is in requests: {:?}",
        request_rows.keys()
    );
    let request_sli = history_series(&ch, project_id, request_slo_id, "SLI", now).await?;
    assert_eq!(request_sli.len(), 1, "{request_sli:?}");
    assert!(close(request_sli[0].1, 90.0));
    Ok(())
}

/// A guard: an SLO without monitors is not measured. It writes no history and posts its
/// target alone, which keeps it in the SLO dashboard's picker.
#[tokio::test]
async fn a_guard_posts_the_target_alone() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let deps = deps_for(&pool, &ch);
    let now = Utc::now();
    let project_id = seed_project(&pool).await?;
    let slo_id = seed_slo(&pool, project_id, "No monitors yet", "Monitor Uptime").await?;

    let result = run_job(&deps).await?;
    assert_eq!(result.records_processed, 1, "{}", result.summary);

    let status: String =
        sqlx::query_scalar(r#"SELECT "sloStatus" FROM "ServiceLevelObjective" WHERE "_id" = $1"#)
            .bind(slo_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(status, "Misconfigured");

    let rows = slo_metric_rows(&ch, project_id, slo_id).await?;
    assert_eq!(
        rows.keys().map(String::as_str).collect::<Vec<_>>(),
        [SLO_TARGET_PERCENT_METRIC]
    );
    let target = only(&rows, SLO_TARGET_PERCENT_METRIC)?;
    assert!(close(target.value, 99.0));
    assert_eq!(
        target.attributes.get("sloName").map(String::as_str),
        Some("No monitors yet")
    );
    for widget_metric in ["SLI", "ErrorBudgetRemaining", "BurnRate"] {
        let series = history_series(&ch, project_id, slo_id, widget_metric, now).await?;
        assert!(series.is_empty(), "{widget_metric}: {series:?}");
    }
    let catalog: Vec<String> = sqlx::query_scalar(
        r#"SELECT "name" FROM "MetricType" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(catalog, [SLO_TARGET_PERCENT_METRIC]);
    Ok(())
}
