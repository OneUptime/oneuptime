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
//! - The SLO's feed items (its status, its error budget policy's tier and deploy gate, what
//!   its burn rate rules raise), in Node's words; the Slack messages of the Service Level
//!   Objective rules that pick each change, received by a Slack of the test's own; and the
//!   owners' email, received by a mailbox of the test's own.

use crate::common::stored_jobs::StoredJobs;
use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::routing::post;
use axum::{Json, Router};
use chrono::{DateTime, Datelike, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, parse_datetime_value,
    wire_value_to_f64, ChParamType, ClickHouseBaseline, ClickHouseClient, ClickHouseConfig,
    ClusterTarget, QuerySettings, Statement,
};
use ou_db_pg::testing::{Outage, ToldWorkflows};
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    RecordingRealtimeEmitter, SqlxPgExecutor,
};
use ou_domain_incidents::hooks::{
    register_model_hooks as register_record_hooks, IncidentsHookDeps,
};
use ou_domain_platform::public_dashboard::get_slo_history_metric_name;
use ou_domain_platform::security_data_hooks::slo_left_open::{
    queue_what_was_left_open, CLOSE_LEFT_OPEN_JOB,
};
use ou_domain_platform::security_data_hooks::{
    register_model_hooks as register_platform_hooks, SecurityDataHookDeps,
};
use ou_domain_platform::slo_metric_counting::count_recent_metric_events;
use ou_domain_platform::slo_metrics::{
    SLO_BURN_RATE_METRIC, SLO_ERROR_BUDGET_REMAINING_PERCENT_METRIC,
    SLO_ERROR_BUDGET_REMAINING_SECONDS_METRIC, SLO_METRICS, SLO_SLI_PERCENT_METRIC,
    SLO_STATUS_METRIC, SLO_TARGET_PERCENT_METRIC,
};
use ou_domain_platform::state::{SloMetricKind, SloMetricQueryConfig};
use ou_jobs::PgJobQueue;
use ou_model_hooks::service_hours::testing::stored;
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::slack::SlackClient;
use ou_notifications::workspace_messaging::LiveWorkspaceMessaging;
use ou_testkit::TestClickHouseDatabase;
use ou_workers::catalog::{find_job_spec, JobExecutionResult};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::{ExecutorDeps, WorkerRuntime};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The stack these tests run on: 2 MiB, a quarter of a server thread's (8 MiB). Their creates run
/// hooks that create more inside them, and every such create's futures must fit the stack a
/// worker has, or a server would overflow it where these tests do (#15108). In an unoptimized
/// build the deepest of them needed under 1.5 MiB on 2026-12-19.
const DEEP_HOOKS_STACK_BYTES: usize = 2 * 1024 * 1024;

/// Runs `test` to its end on a runtime of its own, on a thread of [`DEEP_HOOKS_STACK_BYTES`].
fn on_a_deep_stack<F>(test: fn() -> F) -> TestResult
where
    F: std::future::Future<Output = TestResult> + 'static,
{
    let joined = std::thread::Builder::new()
        .stack_size(DEEP_HOOKS_STACK_BYTES)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(test())
        })?
        .join();
    joined.map_err(|_| "the test's thread panicked")?
}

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

/// The hooks the server composes for what the job writes: the base model hooks and the
/// incidents' and alerts' own - their number, first state, owners, label and owner rules, feed,
/// on-call pages and follow-up job, which goes to the job queue.
async fn record_hooks(pool: &PgPool) -> TestResult<PgHookRegistry> {
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let mut hooks = PgHookRegistry::new();
    register_base_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    register_record_hooks(
        &mut hooks,
        &IncidentsHookDeps::default()
            .with_postgres(pool.clone())
            .with_encryption_secret(ENCRYPTION_SECRET),
    )?;
    Ok(hooks)
}

/// The records' service with `hooks`.
fn service_with(pool: &PgPool, hooks: PgHookRegistry) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: ENCRYPTION_SECRET.to_string(),
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

/// The records' service as the server composes it for what the job writes ([`record_hooks`]).
async fn hooked_service(pool: &PgPool) -> TestResult<Arc<PgService>> {
    Ok(service_with(pool, record_hooks(pool).await?))
}

async fn deps_for(pool: &PgPool, ch: &ClickHouseClient) -> TestResult<ExecutorDeps> {
    Ok(ExecutorDeps::new(
        pool.clone(),
        hooked_service(pool).await?,
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone()))
}

/// Runs the job as the worker does: `ou-workers`' executors, then this crate's. What it owes people
/// is told by jobs of their own, which run after it.
async fn run_job(deps: &ExecutorDeps) -> TestResult<JobExecutionResult> {
    let (stub, mut registry) = WorkerRuntime::default_in_memory_executors();
    ou_workers::register_executors(&mut registry, deps);
    ou_domain_platform::register_executors(&mut registry, deps);
    let spec = find_job_spec(JOB, false).ok_or("the catalog has the job")?;
    let ctx = WorkerJobContext::new(JOB, spec.queue, json!({}), JobDeadline::none());
    let result = registry.resolve(spec).execute(spec, &ctx).await?;
    assert_eq!(stub.execution_count(JOB), 0, "{JOB} ran the stub");
    // What it tells people goes out behind it.
    ou_workers::notices_on_their_way::finish().await;
    let failures = ou_workers::testing::run_owed_notices(&registry, &deps.pool).await?;
    assert!(failures.is_empty(), "{failures:?}");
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
               "currentMonitorStatusId", "firstMeasuredAt", "createdByActorType", "createdAt",
               "updatedAt"
           ) VALUES ($1, 1, $2, 'Checkout API', $3, 'Website', $4, $5, 'System', NOW(), NOW())"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(format!("mon-{}", monitor_id.simple()))
    .bind(offline)
    .bind(now - Duration::hours(24))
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
    let deps = deps_for(&pool, &ch).await?;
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
    .map(|r| {
        Ok::<_, sqlx::Error>((
            r.try_get("name")?,
            r.try_get("description")?,
            r.try_get("unit")?,
        ))
    })
    .collect::<Result<_, _>>()?;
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
    let deps = deps_for(&pool, &ch).await?;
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

/// The emails the job sent, as the mail server would have received them.
#[derive(Debug, Default)]
struct Mailbox {
    sent: Mutex<Vec<EmailMessage>>,
}

#[derive(Debug)]
struct ToMailbox(Arc<Mailbox>);

#[async_trait]
impl MailTransport for ToMailbox {
    fn provider_name(&self) -> &'static str {
        "Mailbox"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0.sent.lock().push(message.clone());
        Ok(Some(format!("msg-{}", Uuid::new_v4().simple())))
    }
}

#[async_trait]
impl MailTransports for ToMailbox {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<std::time::Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(ToMailbox(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(ToMailbox(Arc::clone(&self.0)))
    }
}

type SlackCalls = Arc<Mutex<Vec<(String, Value)>>>;

/// A Slack Web API of the test's own, keeping every call, with the channels "slo-status"
/// (`C_STATUS`) and "slo-policy" (`C_POLICY`).
async fn fake_slack() -> TestResult<(String, SlackCalls)> {
    let calls: SlackCalls = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&calls);
    let app =
        Router::new()
            .route(
                "/api/{method}",
                post(
                    move |Path(method): Path<String>,
                          State(calls): State<SlackCalls>,
                          body: Bytes| async move {
                        let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                        calls.lock().push((method, parsed.clone()));
                        Json(json!({
                            "ok": true, "ts": "1700000000.000100", "channel": parsed["channel"],
                            "channels": [
                                { "id": "C_STATUS", "name": "slo-status" },
                                { "id": "C_POLICY", "name": "slo-policy" },
                            ],
                        }))
                    },
                ),
            )
            .with_state(kept);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}/api"), calls))
}

/// What a channel was sent: the bodies of its `chat.postMessage` calls.
fn posted_to(calls: &SlackCalls, channel: &str) -> Vec<String> {
    calls
        .lock()
        .iter()
        .filter(|(method, body)| method == "chat.postMessage" && body["channel"] == channel)
        .map(|(_, body)| body.to_string())
        .collect()
}

const ENCRYPTION_SECRET: &str = "slo-outputs-secret";

/// A project's team of one, Ana, who owns the SLO and is told by email; its server sends
/// email by SMTP (to the mailbox) and posts to Slack (to the fake).
struct Team {
    deps: ExecutorDeps,
    mailbox: Arc<Mailbox>,
    slack: SlackCalls,
    project_id: Uuid,
    user_id: Uuid,
}

async fn seed_team(pool: &PgPool, ch: &ClickHouseClient) -> TestResult<Team> {
    let service = hooked_service(pool).await?;
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version")
           VALUES ($1, NOW(), NOW(), 1) ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "emailServerType" = 'Custom SMTP', "smtpHost" = 'smtp.test.local', "smtpPort" = 587,
               "smtpFromEmail" = 'alerts@oneuptime.com', "smtpFromName" = 'OneUptime'
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    let project_id = seed_project(pool).await?;
    let user_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, 'ana@acme.test', 'Ana Owner', $2, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(user_id)
    .bind(format!("ana-{}", user_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Owners', $3, NOW(), NOW(), 1)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("owners-{}", team_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "projectId", "userId", "email", "isVerified", "verificationCode", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'ana@acme.test', TRUE, '000000', NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserNotificationEmailRollupSetting" ("_id", "projectId", "userId", "isEnabled", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .execute(pool)
    .await?;

    // Slack, with its bot's user, which posting as the bot needs, and two Service Level
    // Objective rules: one that picks the status's "Budget exhausted" (#slo-status, C_STATUS),
    // and one with no change condition, which posts the error budget policy's changes only
    // (#slo-policy, C_POLICY).
    let auth_table = find_table("WorkspaceProjectAuthToken").ok_or("WorkspaceProjectAuthToken")?;
    let mut auth = serde_json::Map::new();
    auth.insert("projectId".to_string(), json!(project_id.to_string()));
    auth.insert("workspaceType".to_string(), json!("Slack"));
    auth.insert("workspaceProjectId".to_string(), json!("T_SLO"));
    auth.insert("authToken".to_string(), json!("xoxb-slo-token"));
    auth.insert(
        "miscData".to_string(),
        json!({ "botUserId": "U_ONEUPTIME" }),
    );
    service
        .create(auth_table, auth, &InteractionProps::root(), Vec::new())
        .await?;
    for (name, rule) in [
        (
            "Status",
            json!({
                "filterCondition": "All",
                "filters": [{ "checkOn": "SLO Status Change", "conditionType": "Contains Any", "value": ["Budget exhausted"] }],
                "shouldPostToExistingChannel": true,
                "existingChannelNames": "slo-status"
            }),
        ),
        (
            "Policy",
            json!({
                "filterCondition": "All",
                "filters": [],
                "shouldPostToExistingChannel": true,
                "existingChannelNames": "slo-policy"
            }),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "WorkspaceNotificationRule" (
                   "_id", "projectId", "name", "eventType", "workspaceType",
                   "notificationRule", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, 'Service Level Objective', 'Slack', $4, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(name)
        .bind(rule)
        .execute(pool)
        .await?;
    }

    let (slack_url, slack) = fake_slack().await?;
    let engine =
        LiveWorkspaceMessaging::new(pool.clone(), Arc::clone(&service), "https://oneuptime.test")
            .with_slack_client(SlackClient::new(slack_url, false));
    let mailbox = Arc::new(Mailbox::default());
    let mail = Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(&service))),
        Arc::new(ToMailbox(Arc::clone(&mailbox))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://oneuptime.test/admin".to_owned(),
    ));
    let deps = ExecutorDeps::new(
        pool.clone(),
        service,
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone())
    .with_env(Arc::new(EnvSource::from_pairs([
        ("HTTP_PROTOCOL", "https"),
        ("HOST", "oneuptime.test"),
    ])))
    .with_mail_service(mail)
    .with_workspace_messaging(Arc::new(engine));
    Ok(Team {
        deps,
        mailbox,
        slack,
        project_id,
        user_id,
    })
}

/// The project's alert states and its one severity.
async fn seed_alert_states(pool: &PgPool, project_id: Uuid) -> TestResult<Uuid> {
    let severity_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertState" (
               "_id", "version", "projectId", "name", "color", "isCreatedState", "isResolvedState", "order",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES
           ($1, 1, $3, 'Triggered', '#ef4444', true, false, 1, 'System', NOW(), NOW()),
           ($2, 1, $3, 'Resolved', '#22c55e', false, true, 2, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Critical', 'critical', '#ef4444', 1, 'System', NOW(), NOW())"#,
    )
    .bind(severity_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    Ok(severity_id)
}

/// The SLO's feed, oldest first: (event type, line, details).
async fn slo_feed(pool: &PgPool, slo_id: Uuid) -> TestResult<Vec<(String, String, String)>> {
    Ok(sqlx::query(
        r#"SELECT "serviceLevelObjectiveFeedEventType", "feedInfoInMarkdown",
                  COALESCE("moreInformationInMarkdown", '') AS "more"
           FROM "ServiceLevelObjectiveFeed"
           WHERE "serviceLevelObjectiveId" = $1 AND "deletedAt" IS NULL
           ORDER BY "postedAt" ASC, "createdAt" ASC"#,
    )
    .bind(slo_id)
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|r| {
        Ok::<_, sqlx::Error>((
            r.try_get("serviceLevelObjectiveFeedEventType")?,
            r.try_get("feedInfoInMarkdown")?,
            r.try_get("more")?,
        ))
    })
    .collect::<Result<_, _>>()?)
}

fn item<'a>(
    feed: &'a [(String, String, String)],
    event_type: &str,
) -> TestResult<&'a (String, String, String)> {
    let found: Vec<&(String, String, String)> =
        feed.iter().filter(|(t, _, _)| t == event_type).collect();
    match found.as_slice() {
        [one] => Ok(one),
        _ => Err(format!("one {event_type} item in {feed:#?}").into()),
    }
}

/// An SLO whose budget is spent: the StatusChanged item with its numbers, the tier it
/// entered (deployments frozen) and the alert its burn rate rule raised, each in Node's
/// words on the SLO's feed; the status posted to the rule that picks "Budget exhausted" and
/// the policy change to the rule that posts policy changes, each to its own channel only;
/// and the owner told by email, once.
#[test]
fn a_budget_spent_is_on_the_feed_in_the_channels_and_told_to_the_owner() -> TestResult {
    on_a_deep_stack(a_budget_spent)
}

async fn a_budget_spent() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let team = seed_team(&pool, &ch).await?;
    let now = Utc::now();
    let project_id = team.project_id;
    let severity_id = seed_alert_states(&pool, project_id).await?;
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
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveOwnerUser" (
               "_id", "version", "projectId", "serviceLevelObjectiveId", "userId", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(slo_id)
    .bind(team.user_id)
    .execute(&pool)
    .await?;
    let tier_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveErrorBudgetPolicyTier" (
               "_id", "version", "projectId", "serviceLevelObjectiveId", "name",
               "thresholdPercentage", "whatWeDo", "freezesDeployments", "isEnabled",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'Freeze', 0.0, 'Stop shipping features.', true, true, 'System', NOW(), NOW())"#,
    )
    .bind(tier_id)
    .bind(project_id)
    .bind(slo_id)
    .execute(&pool)
    .await?;
    let rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveBurnRateRule" (
               "_id", "version", "projectId", "serviceLevelObjectiveId", "name",
               "burnRateThreshold", "longWindowInMinutes", "shortWindowInMinutes",
               "isEnabled", "shouldCreateAlert", "autoResolveAlert", "alertSeverityId",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'Fast burn', 5.0, 60, 5, true, true, true, $4, 'System', NOW(), NOW())"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .bind(slo_id)
    .bind(severity_id)
    .execute(&pool)
    .await?;
    let told = ToldWorkflows::install(&pool);

    run_job(&team.deps).await?;

    let link = format!("https://oneuptime.test/dashboard/{project_id}/slos/{slo_id}");
    let feed = slo_feed(&pool, slo_id).await?;
    let (_, status_line, status_details) = item(&feed, "StatusChanged")?;
    assert_eq!(
        status_line,
        &format!(
            "🔴 [SLO Checkout availability]({link}) is now **Budget Exhausted** (was Healthy)."
        )
    );
    assert!(
        status_details.starts_with("**Status**: Healthy → Budget Exhausted\n\n**SLI**: 95.83"),
        "{status_details}"
    );
    assert!(
        status_details.contains("(over budget by 4"),
        "{status_details}"
    );
    assert!(
        status_details.contains("**Current burn rate**: 100x over the last 1 hour"),
        "{status_details}"
    );
    let (_, tier_line, tier_details) = item(&feed, "ErrorBudgetPolicyTierChanged")?;
    assert_eq!(
        tier_line,
        &format!("📉 [SLO Checkout availability]({link}) entered the **Freeze** tier of its error budget policy. Deployments are frozen.")
    );
    assert!(
        tier_details.contains("**Deployments**: allowed → frozen"),
        "{tier_details}"
    );
    assert!(
        tier_details.ends_with("**What we do**:\n\nStop shipping features."),
        "{tier_details}"
    );
    let alert: (Uuid, i32) = sqlx::query_as(
        r#"SELECT "_id", "alertNumber" FROM "Alert" WHERE "projectId" = $1 AND "seriesFingerprint" = $2"#,
    )
    .bind(project_id)
    .bind(format!("slo:{slo_id}:burn-rule:{rule_id}"))
    .fetch_one(&pool)
    .await?;
    let (_, raised_line, raised_details) = item(&feed, "BurnRateAlertRaised")?;
    assert_eq!(
        raised_line,
        &format!(
            "Burn rate rule **Fast burn** raised [Alert #{}](https://oneuptime.test/dashboard/{project_id}/alerts/{}).",
            alert.1, alert.0
        )
    );
    assert!(
        raised_details.contains("- **Burn rate over the last 60 minutes:** 100x"),
        "{raised_details}"
    );
    assert!(
        raised_details.contains("- **Threshold:** 5x"),
        "{raised_details}"
    );

    // The status went to the rule that picks it, the policy change to the other.
    let status_posts = posted_to(&team.slack, "C_STATUS");
    let policy_posts = posted_to(&team.slack, "C_POLICY");
    assert_eq!(status_posts.len(), 1, "{status_posts:?}");
    assert!(
        status_posts[0].contains("Budget Exhausted"),
        "{}",
        status_posts[0]
    );
    assert!(!status_posts[0].contains("Freeze"), "{}", status_posts[0]);
    assert_eq!(policy_posts.len(), 1, "{policy_posts:?}");
    assert!(policy_posts[0].contains("Freeze"), "{}", policy_posts[0]);
    assert!(
        policy_posts[0].contains("Stop shipping features."),
        "{}",
        policy_posts[0]
    );

    // The owner was emailed, in Node's subject.
    let sent = std::mem::take(&mut *team.mailbox.sent.lock());
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].to, "ana@acme.test");
    assert_eq!(
        sent[0].subject,
        "[SLO Budget Exhausted] Checkout availability"
    );
    assert!(sent[0].html.contains("Checkout availability"));
    assert!(sent[0].html.contains(&link), "the email links the SLO");

    // The next evaluation says nothing again: no transition, no new post, no email.
    sqlx::query(r#"UPDATE "ServiceLevelObjective" SET "nextEvaluationAt" = NULL WHERE "_id" = $1"#)
        .bind(slo_id)
        .execute(&pool)
        .await?;
    run_job(&team.deps).await?;
    assert_eq!(slo_feed(&pool, slo_id).await?.len(), feed.len());
    assert_eq!(posted_to(&team.slack, "C_STATUS").len(), 1);
    assert_eq!(posted_to(&team.slack, "C_POLICY").len(), 1);
    assert!(team.mailbox.sent.lock().is_empty());

    // The workflows that wait for the SLO heard of its new status and of its budget, those that
    // wait for its rule of the alert, as the shipped ones that turn a feature flag off do: once.
    let statuses: Vec<Value> = (told.updated("ServiceLevelObjective").iter())
        .filter_map(|(_, columns)| columns.get("sloStatus").cloned())
        .collect();
    assert_eq!(statuses, ["Budget Exhausted"]);
    let measured = told.columns_updated("ServiceLevelObjective");
    for column in ["currentSliPercentage", "currentBurnRate"] {
        assert!(measured.contains(&column.to_owned()), "{measured:?}");
    }
    let fired: Vec<String> = (told
        .updated("ServiceLevelObjectiveBurnRateRule")
        .into_iter())
    .map(|(rule, _)| rule)
    .collect();
    assert_eq!(fired, [rule_id.to_string()]);
    assert_eq!(
        told.columns_updated("ServiceLevelObjectiveBurnRateRule"),
        ["lastAlertCreatedAt"]
    );
    Ok(())
}

/// A guard: every monitor of the SLO paused. The SLO is Paused, its StatusChanged item says
/// why, and what its burn rate rule had open is resolved; its tier and deploy gate stay.
#[test]
fn a_paused_slo_says_why_and_resolves_what_its_rules_raised() -> TestResult {
    on_a_deep_stack(a_paused_slo)
}

async fn a_paused_slo() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let deps = deps_for(&pool, &ch).await?;
    let now = Utc::now();
    let project_id = seed_project(&pool).await?;
    let severity_id = seed_alert_states(&pool, project_id).await?;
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
    let rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveBurnRateRule" (
               "_id", "version", "projectId", "serviceLevelObjectiveId", "name",
               "burnRateThreshold", "longWindowInMinutes", "shortWindowInMinutes",
               "isEnabled", "shouldCreateAlert", "autoResolveAlert", "alertSeverityId",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'Fast burn', 5.0, 60, 5, true, true, true, $4, 'System', NOW(), NOW())"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .bind(slo_id)
    .bind(severity_id)
    .execute(&pool)
    .await?;

    // The first evaluation raises the rule's alert; then the monitor is turned off.
    run_job(&deps).await?;
    let fingerprint = format!("slo:{slo_id}:burn-rule:{rule_id}");
    let open_alerts = || async {
        sqlx::query_scalar::<_, i64>(
            r#"SELECT COUNT(*) FROM "Alert" a
               JOIN "AlertState" s ON s."_id" = a."currentAlertStateId"
               WHERE a."projectId" = $1 AND a."seriesFingerprint" = $2 AND s."isResolvedState" = false"#,
        )
        .bind(project_id)
        .bind(&fingerprint)
        .fetch_one(&pool)
        .await
    };
    assert_eq!(open_alerts().await?, 1);
    sqlx::query(r#"UPDATE "Monitor" SET "disableActiveMonitoring" = true WHERE "_id" = $1"#)
        .bind(monitor_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"UPDATE "ServiceLevelObjective" SET "nextEvaluationAt" = NULL WHERE "_id" = $1"#)
        .bind(slo_id)
        .execute(&pool)
        .await?;
    run_job(&deps).await?;

    let status: String =
        sqlx::query_scalar(r#"SELECT "sloStatus" FROM "ServiceLevelObjective" WHERE "_id" = $1"#)
            .bind(slo_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(status, "Paused");
    assert_eq!(open_alerts().await?, 0, "the rule's alert is resolved");
    // Through the state timeline's service, in the words Node's guard path used.
    let root_cause: Option<String> = sqlx::query_scalar(
        r#"SELECT t."rootCause" FROM "AlertStateTimeline" t
           JOIN "AlertState" s ON s."_id" = t."alertStateId"
           JOIN "Alert" a ON a."_id" = t."alertId"
           WHERE a."seriesFingerprint" = $1 AND s."isResolvedState" = true"#,
    )
    .bind(&fingerprint)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        root_cause.as_deref(),
        Some("Auto-resolved because the Service Level Objective was disabled or deleted.")
    );
    let feed = slo_feed(&pool, slo_id).await?;
    let paused: Vec<&(String, String, String)> = feed
        .iter()
        .filter(|(t, line, _)| t == "StatusChanged" && line.contains("**Paused**"))
        .collect();
    assert_eq!(paused.len(), 1, "{feed:#?}");
    let link = format!("http://localhost/dashboard/{project_id}/slos/{slo_id}");
    assert_eq!(
        paused[0].1,
        format!("⏸️ [SLO Checkout availability]({link}) is now **Paused** (was Budget Exhausted).")
    );
    assert!(
        paused[0]
            .2
            .contains("**Why**: Every monitor attached to this SLO is archived or disabled"),
        "{}",
        paused[0].2
    );
    assert!(
        paused[0].2.contains("While the SLO is Paused"),
        "{}",
        paused[0].2
    );
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// What the burn rate rules and the error budget policy's tiers raise (#14514).
// ---------------------------------------------------------------------------------------------

/// `value`, an object, as a record's data.
fn object(value: Value) -> TestResult<serde_json::Map<String, Value>> {
    value.as_object().cloned().ok_or_else(|| "an object".into())
}

fn id_of(record: &serde_json::Map<String, Value>) -> TestResult<Uuid> {
    Ok(Uuid::parse_str(
        record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("a created record's _id")?,
    )?)
}

async fn seed_team_row(pool: &PgPool, project_id: Uuid, name: &str) -> TestResult<Uuid> {
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(name)
    .bind(format!("team-{}", team_id.simple()))
    .execute(pool)
    .await?;
    Ok(team_id)
}

/// A user of the project, an accepted member of `team_id`.
async fn seed_member(
    pool: &PgPool,
    project_id: Uuid,
    team_id: Uuid,
    name: &str,
) -> TestResult<Uuid> {
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(user_id)
    .bind(format!("{}@acme.test", user_id.simple()))
    .bind(name)
    .bind(format!("user-{}", user_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(pool)
    .await?;
    Ok(user_id)
}

/// The project's incident states and two severities: an archived one first in the list, then
/// the one a default falls back to, which this returns after the archived one.
async fn seed_incident_states(pool: &PgPool, project_id: Uuid) -> TestResult<(Uuid, Uuid)> {
    sqlx::query(
        r#"INSERT INTO "IncidentState" (
               "_id", "version", "projectId", "name", "slug", "color", "isCreatedState",
               "isResolvedState", "order", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES
           ($1, 1, $3, 'Identified', 'identified', '#ef4444', true, false, 1, 'System', NOW(), NOW()),
           ($2, 1, $3, 'Resolved', 'resolved', '#22c55e', false, true, 2, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(pool)
    .await?;
    let (archived, severity) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" (
               "_id", "version", "projectId", "name", "slug", "color", "order", "isArchived",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES
           ($1, 1, $3, 'Retired', 'retired', '#000000', 1, true, 'System', NOW(), NOW()),
           ($2, 1, $3, 'High', 'high', '#ef4444', 2, false, 'System', NOW(), NOW())"#,
    )
    .bind(archived)
    .bind(severity)
    .bind(project_id)
    .execute(pool)
    .await?;
    Ok((archived, severity))
}

async fn seed_on_call_policy(pool: &PgPool, project_id: Uuid) -> TestResult<Uuid> {
    let policy_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Checkout on call', $3)"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .bind(format!("ocp-{}", policy_id.simple()))
    .execute(pool)
    .await?;
    Ok(policy_id)
}

/// An SLO of 99% over a day whose one monitor has been down for the last hour: its budget is
/// spent, and it burns 100x over any window of the last hour.
async fn seed_burning_slo(pool: &PgPool, project_id: Uuid) -> TestResult<(Uuid, Uuid, Uuid)> {
    let (operational, offline) = seed_monitor_statuses(pool, project_id).await?;
    let monitor_id =
        seed_monitor_down_for_the_last_hour(pool, project_id, (operational, offline), Utc::now())
            .await?;
    let slo_id = seed_slo(pool, project_id, "Checkout availability", "Monitor Uptime").await?;
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveMonitor" ("serviceLevelObjectiveId", "monitorId")
           VALUES ($1, $2)"#,
    )
    .bind(slo_id)
    .bind(monitor_id)
    .execute(pool)
    .await?;
    Ok((slo_id, monitor_id, operational))
}

/// The monitor was up all along after all, and the SLO is evaluated again at once.
async fn recover(pool: &PgPool, slo_id: Uuid, monitor_id: Uuid, operational: Uuid) -> TestResult {
    sqlx::query(
        r#"UPDATE "MonitorStatusTimeline" SET "monitorStatusId" = $2 WHERE "monitorId" = $1"#,
    )
    .bind(monitor_id)
    .bind(operational)
    .execute(pool)
    .await?;
    sqlx::query(r#"UPDATE "Monitor" SET "currentMonitorStatusId" = $2 WHERE "_id" = $1"#)
        .bind(monitor_id)
        .bind(operational)
        .execute(pool)
        .await?;
    sqlx::query(r#"UPDATE "ServiceLevelObjective" SET "nextEvaluationAt" = NULL WHERE "_id" = $1"#)
        .bind(slo_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// The `target` ids `join_table` holds for `record_id` under `column`.
async fn joined(
    pool: &PgPool,
    join_table: &str,
    column: &str,
    target: &str,
    record_id: Uuid,
) -> TestResult<Vec<Uuid>> {
    let sql = format!(
        r#"SELECT "{target}" FROM "{join_table}" WHERE "{column}" = $1 ORDER BY "{target}""#
    );
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(record_id)
        .fetch_all(pool)
        .await?)
}

/// The owners `table` holds of `record_id` (`AlertOwnerUser`, ...), with whether each was
/// told yet.
async fn owners(
    pool: &PgPool,
    table: &str,
    record_column: &str,
    owner_column: &str,
    record_id: Uuid,
) -> TestResult<Vec<(Uuid, bool)>> {
    let sql = format!(
        r#"SELECT "{owner_column}", COALESCE("isOwnerNotified", false)
           FROM "{table}" WHERE "{record_column}" = $1 AND "deletedAt" IS NULL
           ORDER BY "{owner_column}""#
    );
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(record_id)
        .fetch_all(pool)
        .await?)
}

/// The `table` records (`Alert`, `Incident`) of the project raised with `fingerprint`.
async fn raised(
    pool: &PgPool,
    table: &str,
    project_id: Uuid,
    fingerprint: &str,
) -> TestResult<Vec<Uuid>> {
    let sql = format!(
        r#"SELECT "_id" FROM "{table}" WHERE "projectId" = $1 AND "seriesFingerprint" = $2"#
    );
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .bind(fingerprint)
        .fetch_all(pool)
        .await?)
}

/// A source's lifecycle stamps: last alert created, last incident created, last alert
/// resolved, last incident resolved.
type Stamps = [Option<DateTime<Utc>>; 4];

async fn rule_stamps(pool: &PgPool, rule_id: Uuid) -> TestResult<Stamps> {
    source_stamps(pool, "ServiceLevelObjectiveBurnRateRule", rule_id).await
}

/// The lifecycle stamps of the rule or tier `id` of `table`.
async fn source_stamps(pool: &PgPool, table: &str, id: Uuid) -> TestResult<Stamps> {
    let sql = format!(
        r#"SELECT "lastAlertCreatedAt", "lastIncidentCreatedAt", "lastAlertResolvedAt", "lastIncidentResolvedAt"
           FROM "{table}" WHERE "_id" = $1"#
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .fetch_one(pool)
        .await?;
    Ok([
        row.try_get("lastAlertCreatedAt")?,
        row.try_get("lastIncidentCreatedAt")?,
        row.try_get("lastAlertResolvedAt")?,
        row.try_get("lastIncidentResolvedAt")?,
    ])
}

/// The root cause of the row that moved the record into a resolved state, `None` while it is
/// not resolved.
async fn resolved_with(pool: &PgPool, kind: &str, record_id: Uuid) -> TestResult<Option<String>> {
    let sql = format!(
        r#"SELECT t."rootCause" FROM "{kind}" r
           JOIN "{kind}State" s ON s."_id" = r."current{kind}StateId" AND s."isResolvedState" = true
           JOIN "{kind}StateTimeline" t ON t."{lower}Id" = r."_id" AND t."{lower}StateId" = s."_id"
           WHERE r."_id" = $1"#,
        lower = kind.to_lowercase()
    );
    let found: Option<Option<String>> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(record_id)
        .fetch_optional(pool)
        .await?;
    Ok(found.map(Option::unwrap_or_default))
}

/// A burn rate rule as the Dashboard saves it - its templates (the alert's description the
/// built-in one the form fills in), remediation notes, privacy, labels, on-call policies and
/// owners, with the SLO's owners asked for - raises its alert and its incident through the
/// records' service: numbered and in the project's first state by their hooks, in the rule's
/// words, with its root cause, the labels and policy the project has, the owners (a member of
/// an owner team not twice) and the SLO as their resource, never the SLO's monitor; the
/// incident shown on no status page, and its severity never an archived one. While automatic
/// creation is switched off nothing is raised; once the burn recovers, both are resolved
/// through the state timeline's service, saying why.
#[test]
fn a_burn_rate_rule_raises_its_records_in_its_own_words_through_the_records_service() -> TestResult
{
    on_a_deep_stack(a_burn_rate_rule_raising_its_records)
}

async fn a_burn_rate_rule_raising_its_records() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let deps = deps_for(&pool, &ch).await?;
    let project_id = seed_project(&pool).await?;
    let alert_severity = seed_alert_states(&pool, project_id).await?;
    let (archived_severity, incident_severity) = seed_incident_states(&pool, project_id).await?;
    let (slo_id, monitor_id, operational) = seed_burning_slo(&pool, project_id).await?;
    // Ana owns the rule's alerts, with the Payments team; Bob owns the SLO and is in Payments.
    let everyone = seed_team_row(&pool, project_id, "Everyone").await?;
    let payments = seed_team_row(&pool, project_id, "Payments").await?;
    let ana = seed_member(&pool, project_id, everyone, "Ana").await?;
    let bob = seed_member(&pool, project_id, payments, "Bob").await?;
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveOwnerUser" (
               "_id", "version", "projectId", "serviceLevelObjectiveId", "userId", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(slo_id)
    .bind(bob)
    .execute(&pool)
    .await?;
    let label = seed_label(&pool, project_id, "checkout").await?;
    let other_project = seed_project(&pool).await?;
    let foreign_label = seed_label(&pool, other_project, "elsewhere").await?;
    let policy = seed_on_call_policy(&pool, project_id).await?;

    let rule_table = find_table("ServiceLevelObjectiveBurnRateRule").ok_or("the rule table")?;
    let rule = deps
        .service
        .create(
            rule_table,
            object(json!({
                "projectId": project_id.to_string(),
                "serviceLevelObjectiveId": slo_id.to_string(),
                "name": "Fast burn",
                "burnRateThreshold": 5,
                "longWindowInMinutes": 60,
                "shortWindowInMinutes": 5,
                "isEnabled": true,
                "shouldCreateAlert": true,
                "alertSeverityId": alert_severity.to_string(),
                "alertTitleTemplate": "{{sloName}} burns {{ longWindowBurnRate }}x ({{ruleName}})\n{{nobody}}",
                "alertDescriptionTemplate": "SLO \"{{sloName}}\" is burning its error budget too fast. Rule \"{{ruleName}}\": burn rate over the last {{longWindowInMinutes}} minutes is {{longWindowBurnRate}}x and over the last {{shortWindowInMinutes}} minutes is {{shortWindowBurnRate}}x — both at or above the threshold of {{burnRateThreshold}}x. Error budget remaining: {{errorBudgetRemainingPercentage}}% ({{errorBudgetRemainingMinutes}} minutes).",
                "alertRemediationNotes": "Roll back the last deploy of {{sloName}}.",
                "isAlertPrivate": true,
                "alertLabels": [{ "_id": label.to_string() }],
                "alertOwnerUsers": [{ "_id": ana.to_string() }],
                "alertOwnerTeams": [{ "_id": payments.to_string() }],
                "onCallDutyPolicies": [{ "_id": policy.to_string() }],
                "shouldCreateIncident": true,
                "incidentTitleTemplate": "",
                "incidentLabels": [{ "_id": label.to_string() }],
                "incidentOnCallDutyPolicies": [{ "_id": policy.to_string() }],
                "addSloOwnersAsOwners": true
            }))?,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let rule_id = id_of(&rule.record)?;
    // A label of another project, saved before the rule's own check refused one.
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveBurnRateRuleAlertLabel" ("serviceLevelObjectiveBurnRateRuleId", "labelId")
           VALUES ($1, $2)"#,
    )
    .bind(rule_id)
    .bind(foreign_label)
    .execute(&pool)
    .await?;
    let fingerprint = format!("slo:{slo_id}:burn-rule:{rule_id}");
    let told = ToldWorkflows::install(&pool);

    // Switched off, nothing is raised, and the rule records nothing.
    let switched_off = deps.clone().with_env(Arc::new(EnvSource::from_pairs([
        ("DISABLE_AUTOMATIC_ALERT_CREATION", "true"),
        ("DISABLE_AUTOMATIC_INCIDENT_CREATION", " TRUE "),
    ])));
    run_job(&switched_off).await?;
    assert!(raised(&pool, "Alert", project_id, &fingerprint)
        .await?
        .is_empty());
    assert!(raised(&pool, "Incident", project_id, &fingerprint)
        .await?
        .is_empty());
    assert_eq!(rule_stamps(&pool, rule_id).await?, [None; 4]);
    assert_eq!(told.updated("ServiceLevelObjectiveBurnRateRule"), []);

    sqlx::query(r#"UPDATE "ServiceLevelObjective" SET "nextEvaluationAt" = NULL WHERE "_id" = $1"#)
        .bind(slo_id)
        .execute(&pool)
        .await?;
    run_job(&deps).await?;

    // The alert, in the rule's words.
    let alerts = raised(&pool, "Alert", project_id, &fingerprint).await?;
    let [alert_id] = alerts[..] else {
        return Err(format!("one alert: {alerts:?}").into());
    };
    let alert = sqlx::query(
        r#"SELECT a."title", a."description", a."remediationNotes", a."rootCause",
                  COALESCE(a."isPrivate", false) AS "isPrivate", a."isCreatedAutomatically",
                  a."alertSeverityId", a."alertNumber", a."alertNumberWithPrefix", a."monitorId",
                  a."onCallPoliciesStartedAt" IS NOT NULL AS "paged", s."isCreatedState"
           FROM "Alert" a JOIN "AlertState" s ON s."_id" = a."currentAlertStateId"
           WHERE a."_id" = $1"#,
    )
    .bind(alert_id)
    .fetch_one(&pool)
    .await?;
    // Its title is one line, and a name that is no variable is left as written.
    assert_eq!(
        alert.try_get::<String, _>("title")?,
        "Checkout availability burns 100x (Fast burn) {{nobody}}"
    );
    let description: String = alert.try_get("description")?;
    assert!(
        description.starts_with("SLO \"Checkout availability\" is burning its error budget too fast. Rule \"Fast burn\": burn rate over the last 60 minutes is 100x and over the last 5 minutes is 100x — both at or above the threshold of 5x. Error budget remaining: -3"),
        "{description}"
    );
    assert!(description.ends_with(" minutes)."), "{description}");
    assert_eq!(
        alert
            .try_get::<Option<String>, _>("remediationNotes")?
            .as_deref(),
        Some("Roll back the last deploy of Checkout availability.")
    );
    let root_cause =
        "Error budget burn rate breached the \"Fast burn\" rule of SLO \"Checkout availability\".";
    assert_eq!(
        alert.try_get::<Option<String>, _>("rootCause")?.as_deref(),
        Some(root_cause)
    );
    assert!(alert.try_get::<bool, _>("isPrivate")?);
    assert_eq!(
        alert.try_get::<Option<bool>, _>("isCreatedAutomatically")?,
        Some(true)
    );
    assert_eq!(alert.try_get::<Uuid, _>("alertSeverityId")?, alert_severity);
    // Numbered, in the project's first state and paging its policy: the hooks'.
    assert!(alert.try_get::<bool, _>("isCreatedState")?);
    assert_eq!(alert.try_get::<Option<i32>, _>("alertNumber")?, Some(1));
    assert_eq!(
        alert
            .try_get::<Option<String>, _>("alertNumberWithPrefix")?
            .as_deref(),
        Some("#1")
    );
    assert!(alert.try_get::<bool, _>("paged")?);
    // The SLO is its resource, never the SLO's monitor.
    assert_eq!(alert.try_get::<Option<Uuid>, _>("monitorId")?, None);
    assert_eq!(
        joined(
            &pool,
            "AlertServiceLevelObjective",
            "alertId",
            "serviceLevelObjectiveId",
            alert_id
        )
        .await?,
        vec![slo_id]
    );
    // The label of another project is left out.
    assert_eq!(
        joined(&pool, "AlertLabel", "alertId", "labelId", alert_id).await?,
        vec![label]
    );
    assert_eq!(
        joined(
            &pool,
            "AlertOnCallDutyPolicy",
            "alertId",
            "onCallDutyPolicyId",
            alert_id
        )
        .await?,
        vec![policy]
    );
    // Ana and Payments, not yet told; Bob, the SLO's owner, through Payments only.
    assert_eq!(
        owners(&pool, "AlertOwnerUser", "alertId", "userId", alert_id).await?,
        vec![(ana, false)]
    );
    assert_eq!(
        owners(&pool, "AlertOwnerTeam", "alertId", "teamId", alert_id).await?,
        vec![(payments, false)]
    );

    // The incident, in the built-in words.
    let incidents = raised(&pool, "Incident", project_id, &fingerprint).await?;
    let [incident_id] = incidents[..] else {
        return Err(format!("one incident: {incidents:?}").into());
    };
    let incident = sqlx::query(
        r#"SELECT "title", "description", "remediationNotes", "rootCause",
                  COALESCE("isPrivate", false) AS "isPrivate", "incidentSeverityId",
                  "incidentNumber", "isVisibleOnStatusPage",
                  "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated",
                  "subscriberNotificationStatusOnIncidentCreated"
           FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        incident.try_get::<String, _>("title")?,
        "SLO burn rate: Checkout availability — Fast burn"
    );
    assert_eq!(
        incident.try_get::<Option<String>, _>("description")?,
        Some(description)
    );
    assert_eq!(
        incident.try_get::<Option<String>, _>("remediationNotes")?,
        None
    );
    assert_eq!(
        incident
            .try_get::<Option<String>, _>("rootCause")?
            .as_deref(),
        Some(root_cause)
    );
    assert!(!incident.try_get::<bool, _>("isPrivate")?);
    let severity: Uuid = incident.try_get("incidentSeverityId")?;
    assert_ne!(severity, archived_severity, "never an archived severity");
    assert_eq!(severity, incident_severity);
    assert_eq!(
        incident.try_get::<Option<i32>, _>("incidentNumber")?,
        Some(1)
    );
    assert_eq!(
        incident.try_get::<Option<bool>, _>("isVisibleOnStatusPage")?,
        Some(false)
    );
    assert_eq!(
        incident
            .try_get::<Option<bool>, _>("shouldStatusPageSubscribersBeNotifiedOnIncidentCreated")?,
        Some(false)
    );
    assert_eq!(
        incident
            .try_get::<Option<String>, _>("subscriberNotificationStatusOnIncidentCreated")?
            .as_deref(),
        Some("Skipped")
    );
    assert_eq!(
        joined(
            &pool,
            "IncidentServiceLevelObjective",
            "incidentId",
            "serviceLevelObjectiveId",
            incident_id
        )
        .await?,
        vec![slo_id]
    );
    assert!(joined(
        &pool,
        "IncidentMonitor",
        "incidentId",
        "monitorId",
        incident_id
    )
    .await?
    .is_empty());
    assert_eq!(
        joined(&pool, "IncidentLabel", "incidentId", "labelId", incident_id).await?,
        vec![label]
    );
    assert_eq!(
        joined(
            &pool,
            "IncidentOnCallDutyPolicy",
            "incidentId",
            "onCallDutyPolicyId",
            incident_id
        )
        .await?,
        vec![policy]
    );
    // The incident has no owners of its own, so the SLO's own: Bob.
    assert_eq!(
        owners(
            &pool,
            "IncidentOwnerUser",
            "incidentId",
            "userId",
            incident_id
        )
        .await?,
        vec![(bob, false)]
    );
    assert!(owners(
        &pool,
        "IncidentOwnerTeam",
        "incidentId",
        "teamId",
        incident_id
    )
    .await?
    .is_empty());

    // On the SLO's feed: the private alert redacted, the incident linked.
    let feed = slo_feed(&pool, slo_id).await?;
    let (_, alert_line, alert_details) = item(&feed, "BurnRateAlertRaised")?;
    assert_eq!(
        alert_line,
        "Burn rate rule **Fast burn** raised a private alert."
    );
    assert!(
        alert_details.starts_with(
            "- **Visibility:** Private - only its owners and Project Admins can see this alert."
        ),
        "{alert_details}"
    );
    assert!(
        alert_details.contains("- **Burn rate over the last 5 minutes:** 100x"),
        "{alert_details}"
    );
    assert!(!alert_details.contains("burns 100x"), "{alert_details}");
    let (_, incident_line, incident_details) = item(&feed, "BurnRateIncidentDeclared")?;
    assert_eq!(
        incident_line,
        &format!("Burn rate rule **Fast burn** declared [Incident #1](http://localhost/dashboard/{project_id}/incidents/{incident_id}).")
    );
    assert!(
        incident_details
            .starts_with("- **Title:** SLO burn rate: Checkout availability — Fast burn"),
        "{incident_details}"
    );
    let [alert_stamp, incident_stamp, _, _] = rule_stamps(&pool, rule_id).await?;
    assert!(alert_stamp.is_some() && incident_stamp.is_some());

    // The burn recovers: both are resolved through the state timeline's service, saying why.
    recover(&pool, slo_id, monitor_id, operational).await?;
    run_job(&deps).await?;
    assert_eq!(
        resolved_with(&pool, "Alert", alert_id).await?.as_deref(),
        Some("Burn rate dropped below threshold.")
    );
    assert_eq!(
        resolved_with(&pool, "Incident", incident_id)
            .await?
            .as_deref(),
        Some("Burn rate dropped below threshold.")
    );
    let [_, _, alert_resolved, incident_resolved] = rule_stamps(&pool, rule_id).await?;
    assert!(alert_resolved.is_some() && incident_resolved.is_some());
    // Each of the four started the workflows that watch it.
    let mut stamped = told.columns_updated("ServiceLevelObjectiveBurnRateRule");
    stamped.sort();
    assert_eq!(
        stamped,
        [
            "lastAlertCreatedAt",
            "lastAlertResolvedAt",
            "lastIncidentCreatedAt",
            "lastIncidentResolvedAt",
        ]
    );
    let feed = slo_feed(&pool, slo_id).await?;
    let (_, resolved_line, _) = item(&feed, "BurnRateIncidentResolved")?;
    assert_eq!(
        resolved_line,
        "The incident declared by burn rate rule **Fast burn** was resolved."
    );
    item(&feed, "BurnRateAlertResolved")?;
    Ok(())
}

/// A tier of the error budget policy as the Dashboard saves it raises its alert once the SLO
/// is in it, in its own words - the tier's name, threshold and agreement filled in - with its
/// root cause, label, owner team, on-call policy and the SLO as its resource; once the budget
/// recovers out of the tier, the alert is resolved through the state timeline's service,
/// saying so.
#[test]
fn an_error_budget_policy_tier_raises_its_alert_in_its_own_words_and_resolves_it_on_leaving(
) -> TestResult {
    on_a_deep_stack(an_error_budget_policy_tier_raising_its_alert)
}

async fn an_error_budget_policy_tier_raising_its_alert() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let deps = deps_for(&pool, &ch).await?;
    let project_id = seed_project(&pool).await?;
    let severity = seed_alert_states(&pool, project_id).await?;
    let (slo_id, monitor_id, operational) = seed_burning_slo(&pool, project_id).await?;
    let team = seed_team_row(&pool, project_id, "Reliability").await?;
    let label = seed_label(&pool, project_id, "budget").await?;
    let policy = seed_on_call_policy(&pool, project_id).await?;
    let tier = deps
        .service
        .create(
            find_table("ServiceLevelObjectiveErrorBudgetPolicyTier").ok_or("the tier table")?,
            object(json!({
                "projectId": project_id.to_string(),
                "serviceLevelObjectiveId": slo_id.to_string(),
                "name": "Freeze",
                "thresholdPercentage": 0,
                "whatWeDo": "Only reliability work ships.",
                "freezesDeployments": true,
                "isEnabled": true,
                "shouldCreateAlert": true,
                "alertSeverityId": severity.to_string(),
                "alertTitleTemplate": "{{policyTier}} tier: {{sloName}} ({{policyTierThresholdPercentage}}% or less left{{ruleName}})",
                "alertRemediationNotes": "{{policyTierWhatWeDo}}",
                "alertLabels": [{ "_id": label.to_string() }],
                "alertOwnerTeams": [{ "_id": team.to_string() }],
                "onCallDutyPolicies": [{ "_id": policy.to_string() }]
            }))?,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let tier_id = id_of(&tier.record)?;
    let told = ToldWorkflows::install(&pool);

    run_job(&deps).await?;

    let alert_id: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Alert" WHERE "projectId" = $1 AND "seriesFingerprint" = $2"#,
    )
    .bind(project_id)
    .bind(format!("slo:{slo_id}:policy-tier:{tier_id}"))
    .fetch_one(&pool)
    .await?;
    let alert = sqlx::query(
        r#"SELECT "title", "description", "remediationNotes", "rootCause"
           FROM "Alert" WHERE "_id" = $1"#,
    )
    .bind(alert_id)
    .fetch_one(&pool)
    .await?;
    // A rule's variables are empty for a tier.
    assert_eq!(
        alert.try_get::<String, _>("title")?,
        "Freeze tier: Checkout availability (0% or less left)"
    );
    let description: String = alert.try_get("description")?;
    assert!(
        description.starts_with("SLO \"Checkout availability\" is in the \"Freeze\" tier of its error budget policy: -3"),
        "{description}"
    );
    assert!(
        description.ends_with(
            ", at or below the tier's 0%.\n\n**What we do:** Only reliability work ships."
        ),
        "{description}"
    );
    assert_eq!(
        alert
            .try_get::<Option<String>, _>("remediationNotes")?
            .as_deref(),
        Some("Only reliability work ships.")
    );
    assert_eq!(
        alert.try_get::<Option<String>, _>("rootCause")?.as_deref(),
        Some("The error budget left of SLO \"Checkout availability\" is at or below 0%, the \"Freeze\" tier of its error budget policy.")
    );
    assert_eq!(
        joined(&pool, "AlertLabel", "alertId", "labelId", alert_id).await?,
        vec![label]
    );
    assert_eq!(
        joined(
            &pool,
            "AlertOnCallDutyPolicy",
            "alertId",
            "onCallDutyPolicyId",
            alert_id
        )
        .await?,
        vec![policy]
    );
    assert_eq!(
        joined(
            &pool,
            "AlertServiceLevelObjective",
            "alertId",
            "serviceLevelObjectiveId",
            alert_id
        )
        .await?,
        vec![slo_id]
    );
    assert_eq!(
        owners(&pool, "AlertOwnerTeam", "alertId", "teamId", alert_id).await?,
        vec![(team, false)]
    );
    assert!(
        owners(&pool, "AlertOwnerUser", "alertId", "userId", alert_id)
            .await?
            .is_empty()
    );
    let feed = slo_feed(&pool, slo_id).await?;
    let (_, line, details) = item(&feed, "ErrorBudgetPolicyAlertRaised")?;
    assert_eq!(
        line,
        &format!("Error budget policy tier **Freeze** raised [Alert #1](http://localhost/dashboard/{project_id}/alerts/{alert_id}).")
    );
    assert!(
        details.contains("- **Tier applies while:** the error budget left is at or below 0%"),
        "{details}"
    );

    // The budget recovers out of the tier: its alert is resolved, saying so.
    recover(&pool, slo_id, monitor_id, operational).await?;
    run_job(&deps).await?;
    assert_eq!(
        resolved_with(&pool, "Alert", alert_id).await?.as_deref(),
        Some("The error budget of SLO \"Checkout availability\" recovered out of the \"Freeze\" tier of its error budget policy.")
    );
    let resolved_at: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "lastAlertResolvedAt" FROM "ServiceLevelObjectiveErrorBudgetPolicyTier" WHERE "_id" = $1"#,
    )
    .bind(tier_id)
    .fetch_one(&pool)
    .await?;
    assert!(resolved_at.is_some());
    item(
        &slo_feed(&pool, slo_id).await?,
        "ErrorBudgetPolicyAlertResolved",
    )?;
    // Both started the workflows that wait for the tier.
    assert_eq!(
        told.columns_updated("ServiceLevelObjectiveErrorBudgetPolicyTier"),
        ["lastAlertCreatedAt", "lastAlertResolvedAt"]
    );
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Which requests a request SLO counts (#14514).
// ---------------------------------------------------------------------------------------------

async fn seed_service(pool: &PgPool, project_id: Uuid, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(format!("svc-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

/// The SLO measures `service_id`'s requests, and no other service's.
async fn measure_service(pool: &PgPool, slo_id: Uuid, service_id: Uuid) -> TestResult {
    sqlx::query(
        r#"DELETE FROM "ServiceLevelObjectiveService" WHERE "serviceLevelObjectiveId" = $1"#,
    )
    .bind(slo_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveService" ("serviceLevelObjectiveId", "serviceId")
           VALUES ($1, $2)"#,
    )
    .bind(slo_id)
    .bind(service_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// `count` entry spans of `service_id` named `name`, 15 minutes ago - a settled step - each
/// `error_every`th of them an error, written by ClickHouse itself.
async fn seed_spans(
    ch: &ClickHouseClient,
    ids: (Uuid, Uuid),
    name: &str,
    count: u64,
    error_every: Option<u64>,
) -> TestResult {
    seed_spans_at(
        ch,
        ids,
        Utc::now() - Duration::minutes(15),
        name,
        count,
        error_every,
    )
    .await
}

/// `count` entry spans of `service_id` named `name`, started `at`, each `error_every`th of
/// them an error, written by ClickHouse itself.
async fn seed_spans_at(
    ch: &ClickHouseClient,
    (project_id, service_id): (Uuid, Uuid),
    at: DateTime<Utc>,
    name: &str,
    count: u64,
    error_every: Option<u64>,
) -> TestResult {
    let at = format_clickhouse_datetime64(at);
    let status = match error_every {
        Some(every) => format!("if(number % {every} = 0, 2, 1)"),
        None => "1".to_string(),
    };
    ch.execute(&format!(
        "INSERT INTO SpanItemV3Local (projectId, primaryEntityId, startTime, endTime, durationUnixNano, \
         traceId, spanId, name, statusCode, isRootSpan, isEntrySpan, retentionDate, _id, createdAt) \
         SELECT '{project_id}', '{service_id}', toDateTime64('{at}', 9), toDateTime64('{at}', 9), 50000000, \
         toString(number), toString(number), '{name}', {status}, true, true, now() + INTERVAL 30 DAY, \
         toString(generateUUIDv4()), now() FROM numbers({count})"
    ))
    .await?;
    Ok(())
}

/// The SLO's good and total requests, its status, and what its counts were counted for.
async fn request_counts(
    pool: &PgPool,
    slo_id: Uuid,
) -> TestResult<(Option<i64>, Option<i64>, String, Option<String>)> {
    let row = sqlx::query(
        r#"SELECT "goodEventCount"::bigint AS "good", "totalEventCount"::bigint AS "total",
                  COALESCE("sloStatus", '') AS "status", "eventAccumulationFingerprint"
           FROM "ServiceLevelObjective" WHERE "_id" = $1"#,
    )
    .bind(slo_id)
    .fetch_one(pool)
    .await?;
    Ok((
        row.try_get("good")?,
        row.try_get("total")?,
        row.try_get("status")?,
        row.try_get("eventAccumulationFingerprint")?,
    ))
}

/// A request SLO counts its requests in ClickHouse, every one of them - far more than the
/// 200,000 spans of a stretch it once read - and only those its filter keeps, here by the
/// span's name; and keeps what it counted for, so the next evaluation carries on.
#[tokio::test]
async fn a_request_slo_counts_every_request_its_filter_keeps_in_clickhouse() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let deps = deps_for(&pool, &ch).await?;
    let project_id = seed_project(&pool).await?;
    let service = seed_service(&pool, project_id, "Checkout API").await?;
    let slo_id = seed_slo(&pool, project_id, "Checkout requests", "Request Success").await?;
    measure_service(&pool, slo_id, service).await?;
    let filter = "name:\"POST /checkout\"";
    sqlx::query(r#"UPDATE "ServiceLevelObjective" SET "requestFilter" = $2 WHERE "_id" = $1"#)
        .bind(slo_id)
        .bind(filter)
        .execute(&pool)
        .await?;
    // Every 100th checkout fails: 2,001 of 200,100. The health checks all fail, and are not
    // its requests.
    seed_spans(
        &ch,
        (project_id, service),
        "POST /checkout",
        200_100,
        Some(100),
    )
    .await?;
    seed_spans(&ch, (project_id, service), "GET /health", 50, Some(1)).await?;

    run_job(&deps).await?;

    let (good, total, _, fingerprint) = request_counts(&pool, slo_id).await?;
    assert_eq!((good, total), (Some(198_099), Some(200_100)));
    assert_eq!(
        fingerprint.as_deref(),
        Some(
            ou_domain_platform::slo_evaluator::event_accumulation_fingerprint(
                "Request Success",
                &[service.to_string()],
                None,
                Some(filter),
                None,
            )
            .as_str()
        )
    );
    let first: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "firstAccumulatedBucketStartAt" FROM "ServiceLevelObjective" WHERE "_id" = $1"#,
    )
    .bind(slo_id)
    .fetch_one(&pool)
    .await?;
    assert!(first.is_some(), "the start of what it counted is kept");
    Ok(())
}

/// A request filter that cannot be read is not ignored - counting every request while the
/// SLO says it counts some would be a wrong SLI: the SLO is Misconfigured and says why.
#[tokio::test]
async fn a_request_filter_that_cannot_be_read_makes_the_slo_misconfigured() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let deps = deps_for(&pool, &ch).await?;
    let project_id = seed_project(&pool).await?;
    let service = seed_service(&pool, project_id, "Checkout API").await?;
    let slo_id = seed_slo(&pool, project_id, "Checkout requests", "Request Success").await?;
    measure_service(&pool, slo_id, service).await?;
    // `status:` is the explorer's, and what a request SLO decides itself.
    sqlx::query(r#"UPDATE "ServiceLevelObjective" SET "requestFilter" = $2 WHERE "_id" = $1"#)
        .bind(slo_id)
        .bind("@http.route:/checkout* status:error")
        .execute(&pool)
        .await?;
    seed_spans(&ch, (project_id, service), "POST /checkout", 10, None).await?;

    run_job(&deps).await?;

    let (good, total, status, _) = request_counts(&pool, slo_id).await?;
    assert_eq!(status, "Misconfigured");
    assert_eq!((good, total), (None, None), "nothing is measured");
    let feed = slo_feed(&pool, slo_id).await?;
    let (_, _, details) = item(&feed, "StatusChanged")?;
    for words in [
        "This SLO's request filter cannot be read",
        "status:error",
        "is neither. Fix it in Settings, What It Measures.",
    ] {
        assert!(details.contains(words), "{words}: {details}");
    }
    Ok(())
}

/// An SLO measuring another service counts its requests again from the start, rather than
/// carry on adding to the counts of the service it measured before.
#[tokio::test]
async fn a_request_slo_whose_services_change_counts_again() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let deps = deps_for(&pool, &ch).await?;
    let project_id = seed_project(&pool).await?;
    let checkout = seed_service(&pool, project_id, "Checkout API").await?;
    let payments = seed_service(&pool, project_id, "Payments API").await?;
    let slo_id = seed_slo(&pool, project_id, "Requests", "Request Success").await?;
    measure_service(&pool, slo_id, checkout).await?;
    seed_spans(&ch, (project_id, checkout), "POST /checkout", 30, None).await?;
    // Half the payments fail: 5 of 10.
    seed_spans(&ch, (project_id, payments), "POST /pay", 10, Some(2)).await?;

    run_job(&deps).await?;
    let (good, total, _, before) = request_counts(&pool, slo_id).await?;
    assert_eq!((good, total), (Some(30), Some(30)));

    measure_service(&pool, slo_id, payments).await?;
    sqlx::query(r#"UPDATE "ServiceLevelObjective" SET "nextEvaluationAt" = NULL WHERE "_id" = $1"#)
        .bind(slo_id)
        .execute(&pool)
        .await?;
    run_job(&deps).await?;

    let (good, total, _, after) = request_counts(&pool, slo_id).await?;
    assert_eq!((good, total), (Some(5), Some(10)), "the payments only");
    assert_ne!(after, before);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// What a Metric SLO counts (#14514).
// ---------------------------------------------------------------------------------------------

/// One `MetricItemV3` point of `service_id`'s `name`, `minutes_ago`: `(kind, temporality,
/// attributes as `map(...)` SQL, value, count, bucket counts, explicit bounds)`.
struct MetricPoint<'a> {
    service_id: Uuid,
    name: &'a str,
    kind: &'a str,
    temporality: &'a str,
    attributes: &'a str,
    minutes_ago: i64,
    value: &'a str,
    count: &'a str,
    bucket_counts: &'a str,
    explicit_bounds: &'a str,
}

/// Writes `points` of `project_id`, each series started two days ago: before what is read.
async fn seed_metric_points(
    ch: &ClickHouseClient,
    project_id: Uuid,
    points: &[MetricPoint<'_>],
) -> TestResult {
    let started = Utc::now() - Duration::days(2);
    let started_ns = i128::from(started.timestamp_millis()) * 1_000_000;
    let rows: Vec<String> = points
        .iter()
        .map(|point| {
            let at = Utc::now() - Duration::minutes(point.minutes_ago);
            format!(
                "('{project_id}', '{service}', 'Service', '{name}', '{kind}', '{temporality}', '{time}', {time_ns}, '{start}', {started_ns}, {attributes}, {value}, {count}, {bucket_counts}, {explicit_bounds}, now() + INTERVAL 15 DAY, '{id}', now())",
                service = point.service_id,
                name = point.name,
                kind = point.kind,
                temporality = point.temporality,
                time = at.format("%Y-%m-%d %H:%M:%S"),
                time_ns = i128::from(at.timestamp_millis()) * 1_000_000,
                start = started.format("%Y-%m-%d %H:%M:%S"),
                attributes = point.attributes,
                value = point.value,
                count = point.count,
                bucket_counts = point.bucket_counts,
                explicit_bounds = point.explicit_bounds,
                id = Uuid::new_v4(),
            )
        })
        .collect();
    ch.execute(&format!(
        "INSERT INTO MetricItemV3 (projectId, primaryEntityId, primaryEntityType, name, metricPointType, aggregationTemporality, time, timeUnixNano, startTime, startTimeUnixNano, attributes, value, count, bucketCounts, explicitBounds, retentionDate, _id, createdAt) VALUES {}",
        rows.join(", ")
    ))
    .await?;
    Ok(())
}

/// A Metric SLO of `service_id`, counting as `config` says.
async fn seed_metric_slo(
    pool: &PgPool,
    project_id: Uuid,
    service_id: Uuid,
    config: Value,
) -> TestResult<Uuid> {
    let slo_id = seed_slo(pool, project_id, "Checkout metric", "Metric").await?;
    measure_service(pool, slo_id, service_id).await?;
    sqlx::query(r#"UPDATE "ServiceLevelObjective" SET "metricQueryConfig" = $2 WHERE "_id" = $1"#)
        .bind(slo_id)
        .bind(config)
        .execute(pool)
        .await?;
    Ok(slo_id)
}

/// A counter SLO counts what each of its service's series added - a cumulative series what it
/// grew by, a delta series each point - good where its good condition holds, in ClickHouse:
/// never a gauge of the same name, nor another service's series.
#[tokio::test]
async fn a_counter_slo_counts_what_its_services_series_added() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let deps = deps_for(&pool, &ch).await?;
    let project_id = seed_project(&pool).await?;
    let checkout = seed_service(&pool, project_id, "Checkout API").await?;
    let other = seed_service(&pool, project_id, "Other API").await?;
    let slo_id = seed_metric_slo(
        &pool,
        project_id,
        checkout,
        json!({
            // As its program writes it. It is stored in lower case.
            "metricName": "HTTP.Server.Requests",
            "kind": "Counter",
            "goodFilter": "http.response.status_code:<500",
        }),
    )
    .await?;
    let point = |service_id, kind, temporality, attributes, minutes_ago, value| MetricPoint {
        service_id,
        name: "http.server.requests",
        kind,
        temporality,
        attributes,
        minutes_ago,
        value,
        count: "NULL",
        bucket_counts: "[]",
        explicit_bounds: "[]",
    };
    let ok = "map('http.response.status_code', '200')";
    let failed = "map('http.response.status_code', '503')";
    seed_metric_points(
        &ch,
        project_id,
        &[
            // Running totals: 30 more good requests, 5 more failed ones.
            point(checkout, "Sum", "Cumulative", ok, 25, "100"),
            point(checkout, "Sum", "Cumulative", ok, 15, "130"),
            point(checkout, "Sum", "Cumulative", failed, 25, "7"),
            point(checkout, "Sum", "Cumulative", failed, 15, "12"),
            // What was added since the export before: 4 more good ones.
            point(checkout, "Sum", "Delta", ok, 15, "4"),
            // Not the counter's points, nor the SLO's service's.
            point(checkout, "Gauge", "", ok, 15, "1000"),
            point(other, "Sum", "Delta", ok, 15, "500"),
        ],
    )
    .await?;

    run_job(&deps).await?;

    let (good, total, status, _) = request_counts(&pool, slo_id).await?;
    assert_eq!((good, total), (Some(34), Some(39)), "{status}");
    Ok(())
}

/// A histogram SLO counts its observations, good those in buckets whose upper bound is at or
/// under its value - 0.3 read back as 0.30000000000000004 still is.
#[tokio::test]
async fn a_histogram_slo_counts_the_observations_at_or_under_its_value() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let deps = deps_for(&pool, &ch).await?;
    let project_id = seed_project(&pool).await?;
    let checkout = seed_service(&pool, project_id, "Checkout API").await?;
    let slo_id = seed_metric_slo(
        &pool,
        project_id,
        checkout,
        json!({
            "metricName": "http.server.request.duration",
            "kind": "Histogram",
            "goodAtOrUnder": 0.3,
            "filter": "-@http.route:/health",
        }),
    )
    .await?;
    let point = |attributes, value_count, bucket_counts| MetricPoint {
        service_id: checkout,
        name: "http.server.request.duration",
        kind: "Histogram",
        temporality: "Delta",
        attributes,
        minutes_ago: 15,
        value: "NULL",
        count: value_count,
        bucket_counts,
        explicit_bounds: "[0.1, 0.30000000000000004, 1]",
    };
    seed_metric_points(
        &ch,
        project_id,
        &[
            // 11 observations, 8 of them at or under 0.3.
            point("map('http.route', '/checkout')", "11", "[5, 3, 2, 1]"),
            // Left out by the SLO's filter.
            point("map('http.route', '/health')", "100", "[0, 0, 0, 100]"),
        ],
    )
    .await?;

    run_job(&deps).await?;

    let (good, total, status, _) = request_counts(&pool, slo_id).await?;
    assert_eq!((good, total), (Some(8), Some(11)), "{status}");
    Ok(())
}

/// A Metric SLO whose metric is a gauge counts nothing, and says why rather than wait for
/// events that never come.
#[tokio::test]
async fn a_metric_slo_of_a_gauge_says_it_has_no_events_to_count() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let deps = deps_for(&pool, &ch).await?;
    let project_id = seed_project(&pool).await?;
    let checkout = seed_service(&pool, project_id, "Checkout API").await?;
    let slo_id = seed_metric_slo(
        &pool,
        project_id,
        checkout,
        json!({
            "metricName": "System.CPU.Utilization",
            "kind": "Counter",
            "goodFilter": "@state:idle",
        }),
    )
    .await?;
    seed_metric_points(
        &ch,
        project_id,
        &[MetricPoint {
            service_id: checkout,
            name: "system.cpu.utilization",
            kind: "Gauge",
            temporality: "",
            attributes: "map('state', 'idle')",
            minutes_ago: 15,
            value: "0.4",
            count: "NULL",
            bucket_counts: "[]",
            explicit_bounds: "[]",
        }],
    )
    .await?;

    run_job(&deps).await?;

    let (good, total, status, _) = request_counts(&pool, slo_id).await?;
    assert_eq!(status, "Misconfigured");
    assert_eq!((good, total), (None, None), "nothing is measured");
    let feed = slo_feed(&pool, slo_id).await?;
    let (_, _, details) = item(&feed, "StatusChanged")?;
    assert!(
        details.contains("This SLO's metric is a gauge, which has no events to count"),
        "{details}"
    );
    Ok(())
}

/// A request SLO's burn rate rule reads its windows up to the newest counted step, as every
/// window of the SLO does: its 5-minute window holds that step, so a fast burn of the newest
/// requests raises the rule's alert.
#[test]
fn a_request_slo_s_fast_burn_raises_its_rule_s_alert() -> TestResult {
    on_a_deep_stack(a_request_slo_s_fast_burn)
}

async fn a_request_slo_s_fast_burn() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let deps = deps_for(&pool, &ch).await?;
    let project_id = seed_project(&pool).await?;
    let alert_severity = seed_alert_states(&pool, project_id).await?;
    let service = seed_service(&pool, project_id, "Checkout API").await?;
    let slo_id = seed_slo(&pool, project_id, "Checkout requests", "Request Success").await?;
    measure_service(&pool, slo_id, service).await?;
    let rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveBurnRateRule" (
               "_id", "version", "projectId", "serviceLevelObjectiveId", "name",
               "burnRateThreshold", "longWindowInMinutes", "shortWindowInMinutes",
               "isEnabled", "shouldCreateAlert", "autoResolveAlert", "alertSeverityId",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'Fast burn', 14.4, 60, 5, true, true, true, $4, 'System', NOW(), NOW())"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .bind(slo_id)
    .bind(alert_severity)
    .execute(&pool)
    .await?;
    // Every request of the newest settled step fails - and of the step after it, the newest
    // settled one should the evaluation start a step later.
    let newest = ou_domain_platform::slo::settled_request_step_end(Utc::now())
        - Duration::minutes(ou_domain_platform::slo::SLO_REQUEST_STEP_MINUTES);
    for step in [newest, newest + Duration::minutes(5)] {
        seed_spans_at(
            &ch,
            (project_id, service),
            step + Duration::seconds(150),
            "POST /checkout",
            20,
            Some(1),
        )
        .await?;
    }

    run_job(&deps).await?;

    let [alert_created, ..] = rule_stamps(&pool, rule_id).await?;
    assert!(alert_created.is_some(), "the rule raised its alert");
    Ok(())
}

/// A burn rate rule looks back over service hours alone (#1599): an outage of the night raises
/// nothing, and one that lasts until the service opens is judged with the hour before it closed.
#[test]
fn a_burn_rate_rule_looks_back_over_service_hours() -> TestResult {
    on_a_deep_stack(a_rule_over_service_hours)
}

async fn a_rule_over_service_hours() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let deps = deps_for(&pool, &ch).await?;
    let project_id = seed_project(&pool).await?;
    let severity = seed_alert_states(&pool, project_id).await?;
    let statuses = seed_monitor_statuses(&pool, project_id).await?;
    let days = [
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
    ];
    let daytime = stored("UTC", &days.map(|day| (day, "09:00", day, "17:00")))?;
    let (night, morning) = ("2026-07-13T02:00:00Z", "2026-07-13T09:30:00Z");

    // The monitor is down for the last hour. A target of 99 % makes that a burn of 100x.
    for (now, hours, threshold, raises) in [
        (night, None, 60.0, true),
        (night, Some(&daytime), 0.5, false),
        (morning, None, 60.0, true),
        // Half of the last hour of service: half past four to five, and nine to half past nine.
        (morning, Some(&daytime), 60.0, false),
        (morning, Some(&daytime), 40.0, true),
    ] {
        let now: DateTime<Utc> = now.parse()?;
        let monitor = seed_monitor_down_for_the_last_hour(&pool, project_id, statuses, now).await?;
        let slo = seed_slo(&pool, project_id, "Shop", "Monitor Uptime").await?;
        sqlx::query(
            r#"WITH hours AS (
                   UPDATE "ServiceLevelObjective"
                   SET "serviceHours" = $3, "serviceHoursTimezone" = 'UTC' WHERE "_id" = $1
               )
               INSERT INTO "ServiceLevelObjectiveMonitor" ("serviceLevelObjectiveId", "monitorId")
               VALUES ($1, $2)"#,
        )
        .bind(slo)
        .bind(monitor)
        .bind(hours)
        .execute(&pool)
        .await?;
        let rule = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjectiveBurnRateRule" (
                   "_id", "version", "projectId", "serviceLevelObjectiveId", "name",
                   "burnRateThreshold", "longWindowInMinutes", "shortWindowInMinutes",
                   "isEnabled", "shouldCreateAlert", "autoResolveAlert", "alertSeverityId"
               ) VALUES ($1, 1, $2, $3, 'Fast burn', $4::float8, 60, 5, true, true, true, $5)"#,
        )
        .bind(rule)
        .bind(project_id)
        .bind(slo)
        .bind(threshold)
        .bind(severity)
        .execute(&pool)
        .await?;

        ou_domain_platform::slo_evaluator::evaluate_single_slo(&deps, project_id, slo, now).await?;
        let [alert_created, ..] = rule_stamps(&pool, rule).await?;
        let is_open_at_night = hours.is_none();
        assert_eq!(
            alert_created.is_some(),
            raises,
            "{threshold}x at {now}, around the clock: {is_open_at_night}"
        );
    }
    Ok(())
}

// ============================================================================
// What a rule, a tier or the SLO resolves once it stops raising it (#14958)
// ============================================================================

/// The job's deps on the records' service with the platform's own hooks too - the SLO's, its
/// burn rate rules' and its policy tiers' among them - as the server composes them: a change
/// of a rule, a tier or the SLO through the API resolves what it stops raising.
async fn deps_with_slo_hooks(pool: &PgPool, ch: &ClickHouseClient) -> TestResult<ExecutorDeps> {
    let mut hooks = record_hooks(pool).await?;
    register_platform_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    Ok(ExecutorDeps::new(
        pool.clone(),
        service_with(pool, hooks),
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone()))
}

/// What a burn rate rule and a policy tier of a burning SLO raised in one evaluation.
struct RaisedRecords {
    deps: ExecutorDeps,
    project_id: Uuid,
    slo_id: Uuid,
    rule_id: Uuid,
    tier_id: Uuid,
    rule_alert: Uuid,
    rule_incident: Uuid,
    tier_alert: Uuid,
}

/// An SLO burning 100x with its budget spent, whose burn rate rule raises an alert and
/// declares an incident and whose tier at 0% raises an alert, both saved through the API's
/// service and evaluated once.
async fn raise_by_a_rule_and_a_tier(
    pool: &PgPool,
    ch: &ClickHouseClient,
) -> TestResult<RaisedRecords> {
    let deps = deps_with_slo_hooks(pool, ch).await?;
    let project_id = seed_project(pool).await?;
    let alert_severity = seed_alert_states(pool, project_id).await?;
    seed_incident_states(pool, project_id).await?;
    let (slo_id, _, _) = seed_burning_slo(pool, project_id).await?;
    let rule = deps
        .service
        .create(
            find_table("ServiceLevelObjectiveBurnRateRule").ok_or("the rule table")?,
            object(json!({
                "projectId": project_id.to_string(),
                "serviceLevelObjectiveId": slo_id.to_string(),
                "name": "Fast burn",
                "burnRateThreshold": 5,
                "longWindowInMinutes": 60,
                "shortWindowInMinutes": 5,
                "isEnabled": true,
                "shouldCreateAlert": true,
                "alertSeverityId": alert_severity.to_string(),
                "shouldCreateIncident": true
            }))?,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let tier = deps
        .service
        .create(
            find_table("ServiceLevelObjectiveErrorBudgetPolicyTier").ok_or("the tier table")?,
            object(json!({
                "projectId": project_id.to_string(),
                "serviceLevelObjectiveId": slo_id.to_string(),
                "name": "Freeze",
                "thresholdPercentage": 0,
                "whatWeDo": "Only reliability work ships.",
                "isEnabled": true,
                "shouldCreateAlert": true,
                "alertSeverityId": alert_severity.to_string()
            }))?,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let (rule_id, tier_id) = (id_of(&rule.record)?, id_of(&tier.record)?);
    run_job(&deps).await?;
    let rule_fingerprint = format!("slo:{slo_id}:burn-rule:{rule_id}");
    let tier_fingerprint = format!("slo:{slo_id}:policy-tier:{tier_id}");
    Ok(RaisedRecords {
        rule_alert: the_one(raised(pool, "Alert", project_id, &rule_fingerprint).await?)?,
        rule_incident: the_one(raised(pool, "Incident", project_id, &rule_fingerprint).await?)?,
        tier_alert: the_one(raised(pool, "Alert", project_id, &tier_fingerprint).await?)?,
        deps,
        project_id,
        slo_id,
        rule_id,
        tier_id,
    })
}

fn the_one(records: Vec<Uuid>) -> TestResult<Uuid> {
    match records[..] {
        [record] => Ok(record),
        _ => Err(format!("one record: {records:?}").into()),
    }
}

/// How many times the feed of the `kind` record (`Alert`, `Incident`) told that it moved
/// into another state: what the state timeline's service posts, and a write round it does not.
async fn state_changes_told(pool: &PgPool, kind: &str, record_id: Uuid) -> TestResult<i64> {
    let sql = format!(
        r#"SELECT COUNT(*) FROM "{kind}Feed"
           WHERE "{lower}Id" = $1 AND "{lower}FeedEventType" = '{kind}StateChanged'"#,
        lower = kind.to_lowercase()
    );
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(record_id)
        .fetch_one(pool)
        .await?)
}

/// Updates the `table` row `id` with `data` as the API does.
async fn update_through_the_api(
    deps: &ExecutorDeps,
    table: &str,
    id: Uuid,
    data: Value,
) -> TestResult {
    deps.service
        .update_one_by_id(
            find_table(table).ok_or("the table")?,
            id,
            object(data)?,
            None,
            &InteractionProps::root(),
        )
        .await?;
    Ok(())
}

/// Deletes the `table` row `id` as the API does.
async fn delete_through_the_api(deps: &ExecutorDeps, table: &str, id: Uuid) -> TestResult {
    deps.service
        .delete_one_by_id(
            find_table(table).ok_or("the table")?,
            id,
            false,
            &InteractionProps::root(),
        )
        .await?;
    Ok(())
}

/// A burn rate rule switched to raise no more alerts resolves the alert it raised, in Node's
/// words, through the state timeline's service - so the alert's feed tells of the move - and
/// forgets it had one open, without a resolve stamp that would hold it back once it raises
/// alerts again. Its incident stays open, and the tier's alert is the tier's. Disabled, the rule
/// resolves its incident too, saying so, and the alert is not resolved twice.
#[test]
fn a_burn_rate_rule_that_stops_raising_resolves_what_it_raised() -> TestResult {
    on_a_deep_stack(a_burn_rate_rule_that_stops_raising)
}

async fn a_burn_rate_rule_that_stops_raising() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let raised = raise_by_a_rule_and_a_tier(&pool, &ch).await?;
    let rule = "ServiceLevelObjectiveBurnRateRule";
    let told = state_changes_told(&pool, "Alert", raised.rule_alert).await?;

    update_through_the_api(
        &raised.deps,
        rule,
        raised.rule_id,
        json!({ "shouldCreateAlert": false }),
    )
    .await?;
    let alerts_off = "Alert auto-resolved because the SLO burn rate rule that created it no longer raises alerts.";
    assert_eq!(
        resolved_with(&pool, "Alert", raised.rule_alert)
            .await?
            .as_deref(),
        Some(alerts_off)
    );
    assert_eq!(
        state_changes_told(&pool, "Alert", raised.rule_alert).await?,
        told + 1
    );
    assert_eq!(
        resolved_with(&pool, "Incident", raised.rule_incident).await?,
        None
    );
    assert_eq!(
        resolved_with(&pool, "Alert", raised.tier_alert).await?,
        None
    );
    let [alert_open, incident_open, alert_resolved, incident_resolved] =
        rule_stamps(&pool, raised.rule_id).await?;
    assert!(alert_open.is_none() && incident_open.is_some());
    assert!(alert_resolved.is_none() && incident_resolved.is_none());

    update_through_the_api(
        &raised.deps,
        rule,
        raised.rule_id,
        json!({ "isEnabled": false }),
    )
    .await?;
    assert_eq!(
        resolved_with(&pool, "Incident", raised.rule_incident)
            .await?
            .as_deref(),
        Some(
            "Incident auto-resolved because the SLO burn rate rule that declared it was disabled."
        )
    );
    assert_eq!(
        state_changes_told(&pool, "Alert", raised.rule_alert).await?,
        told + 1
    );
    assert_eq!(rule_stamps(&pool, raised.rule_id).await?, [None; 4]);
    assert_eq!(
        resolved_with(&pool, "Alert", raised.tier_alert).await?,
        None
    );
    Ok(())
}

/// An archived SLO is evaluated no more: what its tier and its rule raised is resolved, saying
/// the SLO was archived, and the tier and the rule forget they had it open.
#[test]
fn an_archived_slo_resolves_what_its_tier_and_its_rule_raised() -> TestResult {
    on_a_deep_stack(an_archived_slo)
}

async fn an_archived_slo() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let raised = raise_by_a_rule_and_a_tier(&pool, &ch).await?;

    update_through_the_api(
        &raised.deps,
        "ServiceLevelObjective",
        raised.slo_id,
        json!({ "isArchived": true }),
    )
    .await?;
    for (kind, record) in [
        ("Alert", raised.rule_alert),
        ("Incident", raised.rule_incident),
        ("Alert", raised.tier_alert),
    ] {
        assert_eq!(
            resolved_with(&pool, kind, record).await?.as_deref(),
            Some("Auto-resolved because the Service Level Objective was archived."),
            "{kind} {record}"
        );
    }
    assert_eq!(rule_stamps(&pool, raised.rule_id).await?, [None; 4]);
    assert_eq!(
        source_stamps(
            &pool,
            "ServiceLevelObjectiveErrorBudgetPolicyTier",
            raised.tier_id
        )
        .await?,
        [None; 4]
    );
    Ok(())
}

/// A deleted rule resolves what it raised, saying so - but its alert, resolved by hand and moved
/// on to the project's Postmortem state after Resolved, is past its resolve and left there,
/// untold. A deleted SLO resolves what its tier raised.
#[test]
fn a_deleted_rule_and_a_deleted_slo_resolve_what_they_raised() -> TestResult {
    on_a_deep_stack(a_deleted_rule_and_a_deleted_slo)
}

async fn a_deleted_rule_and_a_deleted_slo() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let raised = raise_by_a_rule_and_a_tier(&pool, &ch).await?;
    let postmortem = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertState" (
               "_id", "version", "projectId", "name", "color", "isCreatedState", "isResolvedState", "order",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Postmortem', '#6b7280', false, false, 3, 'System', NOW(), NOW())"#,
    )
    .bind(postmortem)
    .bind(raised.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "Alert" SET "currentAlertStateId" = $2 WHERE "_id" = $1"#)
        .bind(raised.rule_alert)
        .bind(postmortem)
        .execute(&pool)
        .await?;
    let told = state_changes_told(&pool, "Alert", raised.rule_alert).await?;

    delete_through_the_api(
        &raised.deps,
        "ServiceLevelObjectiveBurnRateRule",
        raised.rule_id,
    )
    .await?;
    assert_eq!(
        resolved_with(&pool, "Incident", raised.rule_incident)
            .await?
            .as_deref(),
        Some("Auto-resolved because the SLO burn rate rule that created it was deleted.")
    );
    let alert_state: Uuid =
        sqlx::query_scalar(r#"SELECT "currentAlertStateId" FROM "Alert" WHERE "_id" = $1"#)
            .bind(raised.rule_alert)
            .fetch_one(&pool)
            .await?;
    assert_eq!(alert_state, postmortem);
    assert_eq!(
        state_changes_told(&pool, "Alert", raised.rule_alert).await?,
        told
    );
    assert_eq!(
        resolved_with(&pool, "Alert", raised.tier_alert).await?,
        None
    );

    delete_through_the_api(&raised.deps, "ServiceLevelObjective", raised.slo_id).await?;
    assert_eq!(
        resolved_with(&pool, "Alert", raised.tier_alert)
            .await?
            .as_deref(),
        Some("Auto-resolved because the Service Level Objective was disabled or deleted.")
    );
    Ok(())
}

/// What of the database does not answer right after an SLO, a rule or a tier was changed: the
/// project's states cannot be read, or no record can be moved into another.
async fn outage_after(pool: &PgPool, changed: &str, of_reads: bool) -> TestResult<Outage> {
    Ok(if of_reads {
        Outage::of_reads(pool, changed, &["AlertState", "IncidentState"]).await?
    } else {
        Outage::of_writes(pool, &["AlertStateTimeline", "IncidentStateTimeline"]).await?
    })
}

/// Runs the one job that a change left behind.
async fn run_what_was_left(jobs: &StoredJobs) -> TestResult {
    let ended = jobs.run(CLOSE_LEFT_OPEN_JOB).await?;
    match ended.as_slice() {
        [Ok(_)] => Ok(()),
        _ => Err(format!("one job that does it: {ended:?}").into()),
    }
}

impl RaisedRecords {
    /// The rule's alert, its incident, and the tier's alert.
    fn records(&self) -> [(&'static str, Uuid); 3] {
        [
            ("Alert", self.rule_alert),
            ("Incident", self.rule_incident),
            ("Alert", self.tier_alert),
        ]
    }

    /// Why each of [`Self::records`] is resolved, or that it is not.
    async fn resolved(&self) -> TestResult<Vec<Option<String>>> {
        let mut causes = Vec::new();
        for (kind, record) in self.records() {
            causes.push(resolved_with(&self.deps.pool, kind, record).await?);
        }
        Ok(causes)
    }

    /// Has a person resolve the `kind` record, or opens it again. A timeline takes no move back up
    /// the project's states, so one that is open again is written as it stands.
    async fn move_by_hand(&self, kind: &str, record: Uuid, to_resolved: bool) -> TestResult {
        let state: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id" FROM "{kind}State" WHERE "projectId" = $1 AND "isResolvedState" = $2"#
        )))
        .bind(self.project_id)
        .bind(to_resolved)
        .fetch_one(&self.deps.pool)
        .await?;
        if !to_resolved {
            let opened =
                format!(r#"UPDATE "{kind}" SET "current{kind}StateId" = $2 WHERE "_id" = $1"#);
            sqlx::query(sqlx::AssertSqlSafe(opened))
                .bind(record)
                .bind(state)
                .execute(&self.deps.pool)
                .await?;
            return Ok(());
        }
        let timeline = format!("{kind}StateTimeline");
        let its_id = kind.to_lowercase();
        self.deps
            .service
            .create(
                find_table(&timeline).ok_or("the timeline")?,
                object(json!({
                    "projectId": self.project_id.to_string(),
                    (format!("{its_id}Id")): record.to_string(),
                    (format!("{its_id}StateId")): state.to_string(),
                    "rootCause": "By hand."
                }))?,
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        Ok(())
    }
}

/// Whoever archives, disables or deletes an SLO, or disables or deletes a rule, while the database
/// fails sees that it worked, and what was open is resolved once the database answers again, with
/// the words it has when it is resolved at once. The rule and the tier forget they had it open.
#[test]
fn what_an_slo_left_open_is_closed_once_the_database_answers() -> TestResult {
    on_a_deep_stack(what_an_slo_left_open)
}

async fn what_an_slo_left_open() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let jobs = StoredJobs::new(&deps_with_slo_hooks(&pool, &ch).await?).await?;
    let (slo, rule) = ("ServiceLevelObjective", "ServiceLevelObjectiveBurnRateRule");
    let archived = "Auto-resolved because the Service Level Objective was archived.";
    let off = "Auto-resolved because the Service Level Objective was disabled or deleted.";
    let rule_deleted = "Auto-resolved because the SLO burn rate rule that created it was deleted.";
    let alert_off =
        "Alert auto-resolved because the SLO burn rate rule that created it was disabled.";
    let incident_off =
        "Incident auto-resolved because the SLO burn rate rule that declared it was disabled.";
    // What is changed - deleted, where nothing is written - and why its rule's alert and incident
    // and its tier's alert are resolved.
    let changes = [
        (
            slo,
            Some(json!({ "isArchived": true })),
            [Some(archived); 3],
        ),
        (slo, Some(json!({ "isEnabled": false })), [Some(off); 3]),
        (slo, None, [Some(off); 3]),
        (
            rule,
            Some(json!({ "isEnabled": false })),
            [Some(alert_off), Some(incident_off), None],
        ),
        (rule, None, [Some(rule_deleted), Some(rule_deleted), None]),
    ];
    for (table, writes, why) in changes {
        for of_reads in [true, false] {
            let what = format!("{table}, {writes:?}, reads fail: {of_reads}");
            let raised = raise_by_a_rule_and_a_tier(&pool, &ch).await?;
            let id = if table == slo {
                raised.slo_id
            } else {
                raised.rule_id
            };

            let outage = outage_after(&pool, table, of_reads).await?;
            match &writes {
                Some(data) => {
                    update_through_the_api(&raised.deps, table, id, data.clone()).await?;
                }
                None => delete_through_the_api(&raised.deps, table, id).await?,
            }
            outage.end(&pool).await?;
            assert_eq!(raised.resolved().await?, [None, None, None], "{what}");

            run_what_was_left(&jobs).await?;
            assert_eq!(
                raised.resolved().await?,
                why.map(|why| why.map(str::to_string)),
                "{what}"
            );
            if writes.is_some() {
                assert_eq!(
                    rule_stamps(&pool, raised.rule_id).await?,
                    [None; 4],
                    "{what}"
                );
            }
        }
    }

    // Nothing is left behind by a change after which all of it was done at once.
    let raised = raise_by_a_rule_and_a_tier(&pool, &ch).await?;
    update_through_the_api(
        &raised.deps,
        slo,
        raised.slo_id,
        json!({ "isArchived": true }),
    )
    .await?;
    assert_eq!(
        raised.resolved().await?,
        [(); 3].map(|()| Some(archived.to_string()))
    );
    assert!(jobs.run(CLOSE_LEFT_OPEN_JOB).await?.is_empty());
    Ok(())
}

/// What the job finds changed since is left as it is: what an SLO raises that is evaluated again,
/// an alert that somebody opened again, and an incident that somebody resolved.
#[test]
fn what_became_of_an_slo_s_records_meanwhile_stays() -> TestResult {
    on_a_deep_stack(what_became_of_an_slo_s_records)
}

async fn what_became_of_an_slo_s_records() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let slo = "ServiceLevelObjective";

    let raised = raise_by_a_rule_and_a_tier(&pool, &ch).await?;
    let stamps = rule_stamps(&pool, raised.rule_id).await?;
    let jobs = StoredJobs::new(&raised.deps).await?;
    let outage = outage_after(&pool, slo, false).await?;
    for is_archived in [true, false] {
        let data = json!({ "isArchived": is_archived });
        update_through_the_api(&raised.deps, slo, raised.slo_id, data).await?;
    }
    outage.end(&pool).await?;
    run_what_was_left(&jobs).await?;
    assert_eq!(raised.resolved().await?, [None, None, None]);
    assert_eq!(rule_stamps(&pool, raised.rule_id).await?, stamps);

    let outage = outage_after(&pool, slo, false).await?;
    update_through_the_api(
        &raised.deps,
        slo,
        raised.slo_id,
        json!({ "isArchived": true }),
    )
    .await?;
    outage.end(&pool).await?;
    for (kind, record, to_resolved) in [
        ("Alert", raised.rule_alert, true),
        ("Alert", raised.rule_alert, false),
        ("Incident", raised.rule_incident, true),
    ] {
        raised.move_by_hand(kind, record, to_resolved).await?;
    }
    run_what_was_left(&jobs).await?;
    let archived = "Auto-resolved because the Service Level Objective was archived.";
    assert_eq!(
        raised.resolved().await?,
        [None, Some("By hand."), Some(archived)].map(|why| why.map(str::to_string))
    );
    Ok(())
}

/// A server before left open what an SLO, a rule or a tier had raised when the database failed
/// right after the change. Once after an upgrade that is closed, in the words the change would have
/// given it; what is raised still, and what somebody opened again, stays.
#[test]
fn what_servers_before_left_open_of_slos_is_closed_after_an_upgrade() -> TestResult {
    on_a_deep_stack(what_servers_before_left_open_of_slos)
}

async fn what_servers_before_left_open_of_slos() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let archived = "Auto-resolved because the Service Level Objective was archived.";
    let deleted = "Auto-resolved because the SLO burn rate rule that created it was deleted.";
    let no_alerts =
        "Alert auto-resolved because the error budget policy tier that raised it no longer raises alerts.";
    let mut slos = Vec::new();
    for _ in 0..4 {
        slos.push(raise_by_a_rule_and_a_tier(&pool, &ch).await?);
    }
    let [archived_slo, lost_rule, on, opened_again] = slos.as_slice() else {
        return Err("four SLOs".into());
    };
    // Written round the hooks, as a change whose records could not be resolved leaves them.
    for (sql, id) in [
        (
            r#"UPDATE "ServiceLevelObjective" SET "isArchived" = true WHERE "_id" = $1"#,
            archived_slo.slo_id,
        ),
        (
            r#"UPDATE "ServiceLevelObjective" SET "isArchived" = true WHERE "_id" = $1"#,
            opened_again.slo_id,
        ),
        (
            r#"DELETE FROM "ServiceLevelObjectiveBurnRateRule" WHERE "_id" = $1"#,
            lost_rule.rule_id,
        ),
        (
            r#"UPDATE "ServiceLevelObjectiveErrorBudgetPolicyTier" SET "shouldCreateAlert" = false
               WHERE "_id" = $1"#,
            lost_rule.tier_id,
        ),
    ] {
        sqlx::query(sql).bind(id).execute(&pool).await?;
    }
    for to_resolved in [true, false] {
        opened_again
            .move_by_hand("Alert", opened_again.rule_alert, to_resolved)
            .await?;
    }

    // A second time, as after an upgrade that was interrupted, changes nothing more.
    let jobs = StoredJobs::new(&on.deps).await?;
    for _ in 0..2 {
        let projects = queue_what_was_left_open(&pool).await?;
        let ended = jobs.run(CLOSE_LEFT_OPEN_JOB).await?;
        assert!(ended.iter().all(Result::is_ok), "{ended:?}");
        assert_eq!(ended.len(), projects);
        for (of, why) in [
            (archived_slo, [Some(archived); 3]),
            (lost_rule, [Some(deleted), Some(deleted), Some(no_alerts)]),
            (on, [None; 3]),
            (opened_again, [None, Some(archived), Some(archived)]),
        ] {
            assert_eq!(of.resolved().await?, why.map(|why| why.map(str::to_string)));
        }
    }
    assert_eq!(rule_stamps(&pool, archived_slo.rule_id).await?, [None; 4]);
    Ok(())
}

#[tokio::test]
async fn a4_t3_19_calendar_month_monitor_uptime_uses_full_month_error_budget_denominator(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let deps = deps_for(&pool, &ch).await?;
    // Pick a deterministic mid-month timestamp (10th of a 31-day month = 10 days elapsed vs 31 full days).
    let now = chrono::DateTime::parse_from_rfc3339("2026-07-11T00:00:00Z")?.with_timezone(&Utc);
    let project_id = seed_project(&pool).await?;
    let statuses = seed_monitor_statuses(&pool, project_id).await?;
    let monitor_id = seed_monitor_down_for_the_last_hour(&pool, project_id, statuses, now).await?;

    let slo_id = seed_slo(&pool, project_id, "Calendar Month Uptime", "Monitor Uptime").await?;
    sqlx::query(
        r#"UPDATE "ServiceLevelObjective"
           SET "windowType" = 'Calendar Month',
               "targetPercentage" = 99.0,
               "timezone" = 'UTC'
           WHERE "_id" = $1"#,
    )
    .bind(slo_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveMonitor" ("serviceLevelObjectiveId", "monitorId")
           VALUES ($1, $2)"#,
    )
    .bind(slo_id)
    .bind(monitor_id)
    .execute(&pool)
    .await?;

    ou_domain_platform::slo_evaluator::evaluate_single_slo(&deps, project_id, slo_id, now)
        .await
        .map_err(|e| format!("evaluate_single_slo failed: {e}"))?;

    // July has 31 days = 2,678,400 seconds. At 99.0% target, 1% error budget = 26,784 seconds
    // (NOT 1% of 10 elapsed days = 8,640 seconds!).
    let budget_total_seconds: f64 = sqlx::query_scalar(
        r#"SELECT "errorBudgetTotalSeconds"::float8 FROM "ServiceLevelObjective" WHERE "_id" = $1"#,
    )
    .bind(slo_id)
    .fetch_one(&pool)
    .await?;
    let expected_full_month_budget = 31.0 * 86_400.0 * 0.01;
    assert!(
        (budget_total_seconds - expected_full_month_budget).abs() < 1.0,
        "CalendarMonth errorBudgetTotalSeconds should use full 31-day month ({expected_full_month_budget}s), got {budget_total_seconds}s"
    );
    Ok(())
}

#[tokio::test]
async fn a4_t3_22_burn_rate_recommendations_exclude_archived_severity_and_use_pg_service(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool).await?;
    let slo_id = seed_slo(&pool, project_id, "Burn Rate Recs SLO", "Monitor Uptime").await?;

    let archived_sev = Uuid::new_v4();
    let active_high = Uuid::new_v4();
    let active_low = Uuid::new_v4();
    for (sid, name, order, archived) in [
        (archived_sev, "Archived Critical", 0, true),
        (active_high, "Active Critical", 1, false),
        (active_low, "Active Warning", 2, false),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertSeverity" (
                   "_id", "projectId", "name", "slug", "color", "order", "isArchived",
                   "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, $4, '#ef4444', $5, $6, NOW(), NOW(), 1)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(format!("sev-{}", sid.simple()))
        .bind(order)
        .bind(archived)
        .execute(&pool)
        .await?;
    }

    let audit = Arc::new(ou_db_pg::RecordingAuditEmitter::default());
    let pg_cfg = ou_domain_platform::state::PlatformConfig::default();
    let store = Arc::new(ou_domain_platform::pg_store::PgPlatformStore::new(
        pool.clone(),
        &pg_cfg,
    ));
    let svc_cfg = ou_db_pg::PgServiceConfig {
        audit_emitter: Some(audit.clone()),
        ..ou_db_pg::PgServiceConfig::default()
    };
    let hooked = Arc::new(ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
        svc_cfg,
    ));
    let mut state = ou_domain_platform::state::PlatformDomainState::in_memory();
    state.config = pg_cfg;
    state.store = store;
    state.hooked_service = Some(hooked);
    let app = crate::common::router(Arc::new(state));
    let user_str = Uuid::new_v4().to_string();
    let project_str = project_id.to_string();
    let hdrs = crate::common::member_headers(&user_str, &project_str, "ProjectOwner");

    let resp = crate::common::send_json(
        &app,
        axum::http::Method::POST,
        "/api/service-level-objective-burn-rate-rule/recommended-rules/add",
        &hdrs,
        &json!({ "serviceLevelObjectiveId": slo_id.to_string() }),
    )
    .await?;
    assert_eq!(
        resp.status,
        axum::http::StatusCode::OK,
        "body={}",
        resp.text()?
    );
    let sev_ids: Vec<Option<Uuid>> = sqlx::query_scalar(
        r#"SELECT "alertSeverityId"
           FROM "ServiceLevelObjectiveBurnRateRule"
           WHERE "serviceLevelObjectiveId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(slo_id)
    .fetch_all(&pool)
    .await?;
    assert!(!sev_ids.is_empty());
    assert!(
        sev_ids.iter().all(|s| *s != Some(archived_sev)),
        "archived AlertSeverity must never be assigned: {sev_ids:?}"
    );
    assert!(
        sev_ids.contains(&Some(active_high)),
        "MostSevere rule must use non-archived active_high: {sev_ids:?}"
    );
    assert!(
        !audit.events().is_empty(),
        "PgService create must emit audit events for recommended burn-rate rules"
    );
    Ok(())
}

#[test]
fn an_slo_that_changed_is_told_to_open_pages_once() -> TestResult {
    on_a_deep_stack(an_slo_that_changed)
}

/// Open pages hear once that an SLO changed when an evaluation gives it other numbers or another
/// status, and hear nothing of one that measures the same again (#17123).
async fn an_slo_that_changed() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let pages = Arc::new(RecordingRealtimeEmitter::default());
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: ENCRYPTION_SECRET.to_string(),
            hooks: record_hooks(&pool).await?,
            realtime_emitter: Some(Arc::clone(&pages) as _),
            ..PgServiceConfig::default()
        },
    );
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::new(service),
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone());
    let project_id = seed_project(&pool).await?;
    let statuses = seed_monitor_statuses(&pool, project_id).await?;
    let monitor_id =
        seed_monitor_down_for_the_last_hour(&pool, project_id, statuses, Utc::now()).await?;
    let measured = seed_slo(&pool, project_id, "Checkout", "Monitor Uptime").await?;
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveMonitor" ("serviceLevelObjectiveId", "monitorId")
           VALUES ($1, $2)"#,
    )
    .bind(measured)
    .bind(monitor_id)
    .execute(&pool)
    .await?;
    let without_monitors = seed_slo(&pool, project_id, "No monitors", "Monitor Uptime").await?;
    let told = |slo: Uuid| {
        let events = pages.events();
        let of_slo = events.iter().filter(|event| {
            event.table_name == "ServiceLevelObjective"
                && event.event_type == "update"
                && event.record_id == slo.to_string()
        });
        of_slo.count()
    };

    // The first numbers of the one, the status Misconfigured of the other.
    run_job(&deps).await?;
    assert_eq!((told(measured), told(without_monitors)), (1, 1));

    // Other numbers; the other SLO keeps its status.
    recover(&pool, measured, monitor_id, statuses.0).await?;
    recover(&pool, without_monitors, monitor_id, statuses.0).await?;
    let evaluated = run_job(&deps).await?;
    assert_eq!(evaluated.records_processed, 2, "{}", evaluated.summary);
    assert_eq!((told(measured), told(without_monitors)), (2, 1));

    // The same numbers.
    recover(&pool, measured, monitor_id, statuses.0).await?;
    let evaluated = run_job(&deps).await?;
    assert_eq!(evaluated.records_processed, 1, "{}", evaluated.summary);
    assert_eq!(told(measured), 2);
    Ok(())
}

/// Live ClickHouse release-check counting via `count_recent_metric_events`: empty/reversed
/// bounds return `(0, 0)`, cumulative counter increases count good vs total in `[from, to)`,
/// and `service_version` narrows counts to one `resource.service.version`.
#[tokio::test]
async fn count_recent_metric_events_counts_counter_increases_and_service_version() -> TestResult {
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let project_id = Uuid::new_v4();
    let checkout = Uuid::new_v4();
    let config = SloMetricQueryConfig {
        metric_name: "HTTP.Server.Requests".to_string(),
        kind: SloMetricKind::Counter,
        good_filter: Some("http.response.status_code:<500".to_string()),
        good_at_or_under: None,
        filter: None,
    };
    let now = Utc::now();
    let from = now - Duration::minutes(15);

    // Boundary cases: no services or inverted range return (0, 0) without querying.
    assert_eq!(
        count_recent_metric_events(
            &ch,
            &project_id.to_string(),
            &[],
            &config,
            (from, now),
            None
        )
        .await?,
        (0, 0)
    );
    assert_eq!(
        count_recent_metric_events(
            &ch,
            &project_id.to_string(),
            &[checkout.to_string()],
            &config,
            (now, from),
            None,
        )
        .await?,
        (0, 0)
    );

    let point = |attributes, minutes_ago, value| MetricPoint {
        service_id: checkout,
        name: "http.server.requests",
        kind: "Sum",
        temporality: "Cumulative",
        attributes,
        minutes_ago,
        value,
        count: "NULL",
        bucket_counts: "[]",
        explicit_bounds: "[]",
    };
    seed_metric_points(
        &ch,
        project_id,
        &[
            // v1: good increases by 40 (10 -> 50), bad increases by 10 (5 -> 15).
            point(
                "map('http.response.status_code', '200', 'resource.service.version', '1.0.0')",
                20,
                "10",
            ),
            point(
                "map('http.response.status_code', '200', 'resource.service.version', '1.0.0')",
                5,
                "50",
            ),
            point(
                "map('http.response.status_code', '503', 'resource.service.version', '1.0.0')",
                20,
                "5",
            ),
            point(
                "map('http.response.status_code', '503', 'resource.service.version', '1.0.0')",
                5,
                "15",
            ),
            // v2: good increases by 20 (0 -> 20).
            point(
                "map('http.response.status_code', '200', 'resource.service.version', '2.0.0')",
                20,
                "0",
            ),
            point(
                "map('http.response.status_code', '200', 'resource.service.version', '2.0.0')",
                4,
                "20",
            ),
        ],
    )
    .await?;

    let services = [checkout.to_string()];
    let (all_good, all_total) = count_recent_metric_events(
        &ch,
        &project_id.to_string(),
        &services,
        &config,
        (from, now),
        None,
    )
    .await?;
    assert_eq!((all_good, all_total), (60, 70));

    let (v2_good, v2_total) = count_recent_metric_events(
        &ch,
        &project_id.to_string(),
        &services,
        &config,
        (from, now),
        Some("2.0.0"),
    )
    .await?;
    assert_eq!((v2_good, v2_total), (20, 20));
    Ok(())
}

/// Regression for #21733: on a Calendar Month Monitor Uptime SLO in Monitor Seconds Average mode,
/// the error budget denominator scales with the number of measured monitors (matching rolling
/// windows and the monthly report) instead of using one monitor's month seconds.
#[tokio::test]
async fn calendar_month_monitor_seconds_average_scales_budget_with_measured_monitors() -> TestResult
{
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let deps = deps_for(&pool, &ch).await?;

    // December 2026 has 31 days (2,678,400 s). Evaluate on Dec 28 (27d elapsed, 4d left).
    let now = chrono::DateTime::parse_from_rfc3339("2026-12-28T00:00:00Z")?.with_timezone(&Utc);
    let oct_start =
        chrono::DateTime::parse_from_rfc3339("2026-10-01T00:00:00Z")?.with_timezone(&Utc);
    let outage_start =
        chrono::DateTime::parse_from_rfc3339("2026-12-14T12:00:00Z")?.with_timezone(&Utc);
    let outage_end = outage_start + chrono::Duration::minutes(5);

    let project_id = seed_project(&pool).await?;
    let (up_id, down_id) = seed_monitor_statuses(&pool, project_id).await?;

    // Ten monitors, each down for 5 minutes (300 s) on Dec 14 at non-overlapping times.
    let mut monitor_ids = Vec::with_capacity(10);
    for idx in 0..10_i64 {
        let mon_id = Uuid::new_v4();
        let slug = format!("msa-mon-{idx}-{}", mon_id.simple());
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
                                      "currentMonitorStatusId", "disableActiveMonitoring", "isArchived",
                                      "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 'Manual', $5, false, false, $6, $6)"#,
        )
        .bind(mon_id)
        .bind(project_id)
        .bind(format!("Monitor {idx}"))
        .bind(&slug)
        .bind(up_id)
        .bind(oct_start)
        .execute(&pool)
        .await?;

        let shift = chrono::Duration::hours(idx);
        for (status, starts, ends) in [
            (up_id, oct_start, Some(outage_start + shift)),
            (down_id, outage_start + shift, Some(outage_end + shift)),
            (up_id, outage_end + shift, None),
        ] {
            sqlx::query(
                r#"INSERT INTO "MonitorStatusTimeline"
                     ("_id", "version", "projectId", "monitorId", "monitorStatusId",
                      "startsAt", "endsAt", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, $5, $5)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(mon_id)
            .bind(status)
            .bind(starts)
            .bind(ends)
            .execute(&pool)
            .await?;
        }
        monitor_ids.push(mon_id);
    }

    let make_cal_slo = |name: &str, mode: &str| {
        let pool = pool.clone();
        let monitor_ids = monitor_ids.clone();
        let name = name.to_string();
        let mode = mode.to_string();
        async move {
            let slo_id = seed_slo(&pool, project_id, &name, "Monitor Uptime").await?;
            sqlx::query(
                r#"UPDATE "ServiceLevelObjective"
                   SET "windowType" = 'Calendar Month',
                       "multiMonitorMode" = $2,
                       "targetPercentage" = 99.9,
                       "timezone" = 'UTC'
                   WHERE "_id" = $1"#,
            )
            .bind(slo_id)
            .bind(&mode)
            .execute(&pool)
            .await?;
            for &mon_id in &monitor_ids {
                sqlx::query(
                    r#"INSERT INTO "ServiceLevelObjectiveMonitor" ("serviceLevelObjectiveId", "monitorId")
                       VALUES ($1, $2)"#,
                )
                .bind(slo_id)
                .bind(mon_id)
                .execute(&pool)
                .await?;
            }
            Ok::<Uuid, Box<dyn std::error::Error + Send + Sync>>(slo_id)
        }
    };

    let msa_slo = make_cal_slo("Fleet Calendar MSA", "Monitor Seconds Average").await?;
    let any_slo = make_cal_slo("Fleet Calendar AnyDown", "Any Monitor Down").await?;

    ou_domain_platform::slo_evaluator::evaluate_single_slo(&deps, project_id, msa_slo, now)
        .await
        .map_err(|e| format!("evaluate MSA slo: {e}"))?;
    ou_domain_platform::slo_evaluator::evaluate_single_slo(&deps, project_id, any_slo, now)
        .await
        .map_err(|e| format!("evaluate AnyDown slo: {e}"))?;

    let (msa_status, msa_total, msa_rem_pct): (String, f64, f64) = sqlx::query_as(
        r#"SELECT "sloStatus", "errorBudgetTotalSeconds"::float8, "errorBudgetRemainingPercentage"::float8
           FROM "ServiceLevelObjective" WHERE "_id" = $1"#,
    )
    .bind(msa_slo)
    .fetch_one(&pool)
    .await?;

    let expected_msa_budget = 10.0 * 31.0 * 86_400.0 * 0.001; // 26,784 s
    let expected_used_pct = (3_000.0 / expected_msa_budget) * 100.0; // ~11.20%
    assert_eq!(msa_status, "Healthy");
    assert!(
        (msa_total - expected_msa_budget).abs() < 1.0,
        "expected MSA budget {expected_msa_budget}s, got {msa_total}s"
    );
    assert!(
        (msa_rem_pct - (100.0 - expected_used_pct)).abs() < 0.1,
        "expected ~{:.2}% remaining, got {msa_rem_pct:.2}%",
        100.0 - expected_used_pct
    );

    // Any Monitor Down still gets one monitor's month budget (2,678.4 s) and exhausts on 3,000 s.
    let (any_status, any_total): (String, f64) = sqlx::query_as(
        r#"SELECT "sloStatus", "errorBudgetTotalSeconds"::float8
           FROM "ServiceLevelObjective" WHERE "_id" = $1"#,
    )
    .bind(any_slo)
    .fetch_one(&pool)
    .await?;
    assert_eq!(any_status, "Budget Exhausted");
    assert!((any_total - (31.0 * 86_400.0 * 0.001)).abs() < 1.0);

    // Monthly report agrees with the overview (~11.20% used, OnTrack) for Monitor Seconds Average.
    let config = ou_domain_platform::state::PlatformConfig::default();
    config.set_now(Some(now));
    let store = ou_domain_platform::pg_store::PgPlatformStore::new(pool.clone(), &config)
        .with_clickhouse(ch.clone());
    let state = ou_domain_platform::state::PlatformDomainState::with_components(
        config,
        Arc::new(store) as Arc<dyn ou_domain_platform::state::PlatformStore>,
        Arc::new(ou_domain_platform::state::InMemoryDataSourceExecutor::default()),
        Arc::new(ou_domain_platform::state::InMemoryOAuthProvider),
    );
    let app = crate::common::router(Arc::new(state));
    let project_str = project_id.to_string();
    let headers = crate::common::user_headers("ada", &project_str);
    let resp = crate::common::send(
        &app,
        axum::http::Method::GET,
        &format!("/api/service-level-objective/{msa_slo}/monthly-report?months=1"),
        &headers,
        None,
    )
    .await?;
    assert_eq!(resp.status, axum::http::StatusCode::OK);
    let body = resp.json()?;
    let month0 = &body["months"][0];
    assert_eq!(month0["verdict"], "OnTrack");
    let reported_used = month0["errorBudgetUsedPercentage"]
        .as_f64()
        .ok_or("missing errorBudgetUsedPercentage")?;
    assert!(
        (reported_used - expected_used_pct).abs() < 0.1,
        "monthly report should match overview (~{expected_used_pct:.2}% used), got {reported_used:.2}%"
    );
    let total_used = body["total"]["errorBudgetUsedPercentage"]
        .as_f64()
        .ok_or("missing total errorBudgetUsedPercentage")?;
    assert!(
        (total_used - expected_used_pct).abs() < 0.1,
        "monthly report total should match (~{expected_used_pct:.2}% used), got {total_used:.2}%"
    );
    Ok(())
}

/// Regression for #21734: at 00:03 on the 1st of a calendar month, the newest settled 5-minute
/// step still belongs to the closing month, so an event SLO must keep measuring the closing month
/// instead of flipping to Misconfigured and auto-resolving open burn rate alerts.
#[tokio::test]
async fn calendar_month_event_slo_keeps_status_and_burn_rate_alerts_at_start_of_month() -> TestResult
{
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let deps = deps_for(&pool, &ch).await?;

    let project_id = seed_project(&pool).await?;
    let _alert_state = seed_alert_states(&pool, project_id).await?;
    let service_id = seed_service(&pool, project_id, "Checkout API").await?;
    let slo_id = seed_slo(&pool, project_id, "Monthly Request SLO", "Request Success").await?;
    measure_service(&pool, slo_id, service_id).await?;

    sqlx::query(
        r#"UPDATE "ServiceLevelObjective"
           SET "windowType" = 'Calendar Month',
               "targetPercentage" = 99.0,
               "timezone" = 'UTC'
           WHERE "_id" = $1"#,
    )
    .bind(slo_id)
    .execute(&pool)
    .await?;

    let rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveBurnRateRule"
             ("_id", "version", "projectId", "serviceLevelObjectiveId", "name", "burnRateThreshold",
              "longWindowInMinutes", "shortWindowInMinutes", "isEnabled",
              "shouldCreateAlert", "shouldCreateIncident", "autoResolveAlert", "autoResolveIncident",
              "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'Fast Burn', 2.0, 60, 5, true, true, false, true, false, NOW(), NOW())"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .bind(slo_id)
    .execute(&pool)
    .await?;

    // Anchor at the 1st of the current UTC month (00:00:00Z) so spans sit well inside ClickHouse TTL.
    let today = Utc::now().date_naive();
    let first_of_month = chrono::NaiveDate::from_ymd_opt(today.year(), today.month(), 1)
        .ok_or("valid month start")?
        .and_hms_opt(0, 0, 0)
        .ok_or("valid midnight")?
        .and_utc();

    // Seed failing traffic (30% errors -> burn rate ~30x > 2x) across the last 20 minutes of the
    // closing month so evaluation right before midnight exhausts the budget and opens an alert.
    for offset_min in [20_i64, 15, 10, 5, 2] {
        seed_spans_at(
            &ch,
            (project_id, service_id),
            first_of_month - chrono::Duration::minutes(offset_min),
            "POST /checkout",
            20,
            Some(3),
        )
        .await?;
    }

    // 1. Evaluate at 23:55:30 on the last day of the previous month: Budget Exhausted, alert opens.
    let before_midnight =
        first_of_month - chrono::Duration::minutes(4) - chrono::Duration::seconds(30);
    ou_domain_platform::slo_evaluator::evaluate_single_slo(
        &deps,
        project_id,
        slo_id,
        before_midnight,
    )
    .await
    .map_err(|e| format!("eval before midnight: {e}"))?;

    let status_before: String =
        sqlx::query_scalar(r#"SELECT "sloStatus" FROM "ServiceLevelObjective" WHERE "_id" = $1"#)
            .bind(slo_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(status_before, "Budget Exhausted");

    let fingerprint = format!("slo:{slo_id}:burn-rule:{rule_id}");
    let open_alert_id = || async {
        sqlx::query_scalar::<_, Uuid>(
            r#"SELECT a."_id" FROM "Alert" a
               JOIN "AlertState" s ON s."_id" = a."currentAlertStateId"
               WHERE a."projectId" = $1 AND a."seriesFingerprint" = $2 AND s."isResolvedState" = false
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(&fingerprint)
        .fetch_optional(&pool)
        .await
    };
    let opened_alert_id = open_alert_id()
        .await?
        .ok_or("burn rate alert should be open before midnight")?;

    // 2. Evaluate at 00:03:00 on the 1st of the new month (counted_until = 00:00:00):
    // Must stay Budget Exhausted (NOT Misconfigured) and keep the open burn-rate alert open!
    let at_0003 = first_of_month + chrono::Duration::minutes(3);
    ou_domain_platform::slo_evaluator::evaluate_single_slo(&deps, project_id, slo_id, at_0003)
        .await
        .map_err(|e| format!("eval at 00:03: {e}"))?;

    let status_at_0003: String =
        sqlx::query_scalar(r#"SELECT "sloStatus" FROM "ServiceLevelObjective" WHERE "_id" = $1"#)
            .bind(slo_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        status_at_0003, "Budget Exhausted",
        "SLO must not flip to Misconfigured at 00:03 on the 1st of a month"
    );

    let active_alert_at_0003 = open_alert_id().await?;
    assert_eq!(
        active_alert_at_0003,
        Some(opened_alert_id),
        "open burn rate alert must remain open at 00:03 on the 1st of a month"
    );

    // 3. Seed healthy spans in [00:00, 00:05) and evaluate at 00:07:30 (counted_until = 00:05:00):
    // Now the first 5-minute step of the new month is settled, so the SLO rolls over cleanly.
    seed_spans_at(
        &ch,
        (project_id, service_id),
        first_of_month + chrono::Duration::minutes(2),
        "POST /checkout",
        25,
        None,
    )
    .await?;
    let at_0007 = first_of_month + chrono::Duration::minutes(7) + chrono::Duration::seconds(30);
    ou_domain_platform::slo_evaluator::evaluate_single_slo(&deps, project_id, slo_id, at_0007)
        .await
        .map_err(|e| format!("eval at 00:07: {e}"))?;

    let (good_new_month, total_new_month, status_new_month, _): (
        Option<i64>,
        Option<i64>,
        String,
        Option<String>,
    ) = request_counts(&pool, slo_id).await?;
    assert_eq!(total_new_month, Some(25));
    assert_eq!(good_new_month, Some(25));
    assert_eq!(status_new_month, "Healthy");

    Ok(())
}
