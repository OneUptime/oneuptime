//! `TelemetryUsage:MeterTelemetryUsage` against a real ClickHouse and
//! PostgreSQL: telemetry is written into ClickHouse's tables as ingest
//! writes it, the job runs as the worker runs it, and the usage rows it
//! stages are read back from PostgreSQL - each one exactly what ClickHouse
//! holds of its resource, product and UTC day, OneUptime's own rows left
//! out. The cases are Node's (`TelemetryUsageMeteringClickhouse.test.ts`,
//! `TelemetryUsageCatchUpStaging.test.ts`, `TelemetryUsageBulkStaging.test.ts`,
//! `TelemetryUsageExceptionSourceScan.test.ts`).

use crate::common::{
    at, clickhouse_with, deps, passed_deadline, run_job, unreachable_clickhouse, unreachable_pool,
    write_unchecked, AnyError, FixedClock, TestResult,
};
use chrono::{DateTime, Duration, NaiveDate, Utc};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_db_ch::ClickHouseClient;
use ou_telemetry_jobs::telemetry_usage::billed::UsageProduct;
use ou_telemetry_jobs::telemetry_usage::meter::{
    meter_all_projects, MeterStopReason, MeterTelemetryUsage, METER_TELEMETRY_USAGE,
    RUN_LOCK_NAMESPACE,
};
use ou_telemetry_jobs::telemetry_usage::staging::{
    usage_day_string, StagingError, UsageCost, UsageStaging,
};
use ou_workers::execution::JobDeadline;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

/// The run's time: 2026-10-23T08:00:00Z.
fn now() -> Result<DateTime<Utc>, AnyError> {
    at(2026, 10, 23, 8, 0)
}

fn day(y: i32, m: u32, d: u32) -> Result<NaiveDate, AnyError> {
    NaiveDate::from_ymd_opt(y, m, d).ok_or_else(|| format!("no day {y}-{m}-{d}").into())
}

/// A ClickHouse `DateTime64` of `at` plus `minutes`.
fn ch_time(at: DateTime<Utc>, minutes: i64) -> String {
    (at + Duration::minutes(minutes))
        .format("%Y-%m-%d %H:%M:%S%.9f")
        .to_string()
}

const RETENTION_DATE: &str = "2099-01-01 00:00:00";

/// The telemetry tables usage reads.
const TELEMETRY_TABLES: &[&str] = &[
    "LogItemV3",
    "SpanItemV3",
    "MetricItemV3",
    "ExceptionItemV3",
    "SecurityEventItemV1",
    "ProfileItemV3",
    "ProfileSampleItemV3",
    "ProfileStackV1",
    "RumSessionV1",
];

async fn insert(ch: &ClickHouseClient, table: &str, rows: &[Value]) -> Result<(), AnyError> {
    let mut body = String::new();
    for row in rows {
        body.push_str(&row.to_string());
        body.push('\n');
    }
    ch.insert_json_each_row_bytes(table, body.as_bytes())
        .await?;
    Ok(())
}

/// What ClickHouse holds of `table`'s rows that `filter` picks, in bytes
/// (`byteSize(*)`).
async fn bytes_of(ch: &ClickHouseClient, table: &str, filter: &str) -> Result<f64, AnyError> {
    let rows: Vec<Value> = ch
        .query_json_rows(&format!(
            "SELECT toFloat64(sum(byteSize(*))) AS b FROM {}.{table} WHERE {filter}",
            ch.database()
        ))
        .await?;
    Ok(rows
        .first()
        .and_then(|row| row.get("b"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0))
}

fn gb(bytes: f64) -> f64 {
    bytes / 1024.0 / 1024.0 / 1024.0
}

fn assert_close(actual: f64, expected: f64, what: &str) {
    let tolerance = expected.abs() * 1e-9 + 1e-15;
    assert!(
        (actual - expected).abs() <= tolerance,
        "{what}: staged {actual}, ClickHouse holds {expected}"
    );
}

async fn seed_project(pool: &PgPool, default_retention: i32) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    write_unchecked(
        pool,
        &format!(
            r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", version, name, slug, "defaultTelemetryRetentionInDays")
               VALUES ('{id}', NOW(), NOW(), 1, 'Metering', 'metering-{}', {default_retention})"#,
            &id.simple().to_string()[..8]
        ),
    )
    .await?;
    Ok(id)
}

async fn seed_service(
    pool: &PgPool,
    project_id: Uuid,
    retention: Option<i32>,
) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    let retention = retention.map_or("NULL".to_string(), |days| days.to_string());
    write_unchecked(
        pool,
        &format!(
            r#"INSERT INTO "Service" ("_id", version, "projectId", name, slug, "retainTelemetryDataForDays")
               VALUES ('{id}', 1, '{project_id}', 'checkout-{id}', 'checkout-{id}', {retention})"#
        ),
    )
    .await?;
    Ok(id)
}

async fn seed_rum_application(
    pool: &PgPool,
    project_id: Uuid,
    retention: i32,
) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    write_unchecked(
        pool,
        &format!(
            r#"INSERT INTO "RumApplication" ("_id", version, "projectId", name, slug, "appIdentifier", "sessionReplayRetentionInDays")
               VALUES ('{id}', 1, '{project_id}', 'web', 'web-{short}', 'app-{short}', {retention})"#,
            short = &id.simple().to_string()[..8]
        ),
    )
    .await?;
    Ok(id)
}

/// One usage row as PostgreSQL holds it.
#[derive(Debug, Clone, PartialEq)]
struct UsageRow {
    product: String,
    day: String,
    entity_id: Uuid,
    entity_type: Option<String>,
    gb: f64,
    exception_gb: Option<f64>,
    retention: Option<i32>,
    cost: f64,
    created_at: DateTime<Utc>,
    reported: bool,
}

async fn usage_rows(pool: &PgPool, project_id: Uuid) -> Result<Vec<UsageRow>, AnyError> {
    let rows = sqlx::query(
        r#"SELECT "productType", "day", "primaryEntityId", "primaryEntityType",
                  "dataIngestedInGB"::float8 AS gb, "exceptionDataIngestedInGB"::float8 AS exception_gb,
                  "retainTelemetryDataForDays", "totalCostInUSD"::float8 AS cost, "createdAt",
                  "isReportedToBillingProvider"
           FROM "TelemetryUsageBilling" WHERE "projectId" = $1
           ORDER BY "createdAt", "productType", "primaryEntityId""#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(UsageRow {
                product: row.try_get("productType")?,
                day: row.try_get("day")?,
                entity_id: row.try_get("primaryEntityId")?,
                entity_type: row.try_get("primaryEntityType")?,
                gb: row.try_get("gb")?,
                exception_gb: row.try_get("exception_gb")?,
                retention: row.try_get("retainTelemetryDataForDays")?,
                cost: row.try_get("cost")?,
                created_at: row.try_get("createdAt")?,
                reported: row.try_get("isReportedToBillingProvider")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()
        .map_err(Into::into)
}

fn the_row<'a>(
    rows: &'a [UsageRow],
    product: &str,
    day: &str,
    entity: Uuid,
) -> Result<&'a UsageRow, AnyError> {
    rows.iter()
        .find(|row| row.product == product && row.day == day && row.entity_id == entity)
        .ok_or_else(|| format!("no {product} row of {day} for {entity} in {rows:#?}").into())
}

/// The telemetry of one project, written as ingest writes it: a service's
/// logs, spans, metrics, exceptions (found in logs, in spans, and of no
/// source), profiles and security events; a RUM application's sessions; a
/// monitor's logs and an excluded metric, never billed.
struct Telemetry {
    project_id: Uuid,
    service_id: Uuid,
    monitor_id: Uuid,
    rum_application_id: Uuid,
}

async fn write_telemetry(
    ch: &ClickHouseClient,
    t: &Telemetry,
    days: &[DateTime<Utc>],
) -> Result<(), AnyError> {
    let project = t.project_id.to_string();
    let service = t.service_id.to_string();
    let monitor = t.monitor_id.to_string();
    let rum = t.rum_application_id.to_string();
    for (index, at) in days.iter().enumerate() {
        let n = index as i64;
        insert(
            ch,
            "LogItemV3",
            &[
                json!({"projectId": project, "primaryEntityId": service, "primaryEntityType": "OpenTelemetry", "time": ch_time(*at, 60), "body": format!("checkout failed {n} {}", "x".repeat(500)), "attributes": {"http.route": "/checkout"}, "retentionDate": RETENTION_DATE}),
                json!({"projectId": project, "primaryEntityId": service, "primaryEntityType": "OpenTelemetry", "time": ch_time(*at, 61), "body": "payment ok", "retentionDate": RETENTION_DATE}),
                json!({"projectId": project, "primaryEntityId": monitor, "primaryEntityType": "Monitor", "time": ch_time(*at, 62), "body": "monitor reading", "retentionDate": RETENTION_DATE}),
            ],
        )
        .await?;
        insert(
            ch,
            "SpanItemV3",
            &[json!({"projectId": project, "primaryEntityId": service, "primaryEntityType": "OpenTelemetry", "startTime": ch_time(*at, 70), "endTime": ch_time(*at, 71), "traceId": format!("trace-{n}"), "spanId": format!("span-{n}"), "name": "POST /checkout", "attributes": {"http.route": "/checkout"}, "retentionDate": RETENTION_DATE})],
        )
        .await?;
        insert(
            ch,
            "ExceptionItemV3",
            &[
                json!({"projectId": project, "primaryEntityId": service, "primaryEntityType": "OpenTelemetry", "time": ch_time(*at, 80), "message": "found in a log", "stackTrace": "at log()", "attributes": {"exception.source": "log"}, "retentionDate": RETENTION_DATE}),
                json!({"projectId": project, "primaryEntityId": service, "primaryEntityType": "OpenTelemetry", "time": ch_time(*at, 81), "message": "found in a span", "stackTrace": "at span()", "attributes": {"exception.source": "span"}, "retentionDate": RETENTION_DATE}),
                json!({"projectId": project, "primaryEntityId": service, "primaryEntityType": "OpenTelemetry", "time": ch_time(*at, 82), "message": "of no source", "stackTrace": "at old()", "retentionDate": RETENTION_DATE}),
            ],
        )
        .await?;
        insert(
            ch,
            "MetricItemV3",
            &[
                json!({"projectId": project, "primaryEntityId": service, "primaryEntityType": "OpenTelemetry", "name": "http.server.duration", "time": ch_time(*at, 90), "value": 12.5, "retentionDate": RETENTION_DATE}),
                json!({"projectId": project, "primaryEntityId": service, "primaryEntityType": "OpenTelemetry", "name": "oneuptime.telemetry.usage.bytes", "time": ch_time(*at, 91), "value": 99.0, "retentionDate": RETENTION_DATE}),
            ],
        )
        .await?;
        insert(
            ch,
            "SecurityEventItemV1",
            &[json!({"projectId": project, "primaryEntityId": service, "primaryEntityType": "OpenTelemetry", "time": ch_time(*at, 100), "message": "login refused", "retentionDate": RETENTION_DATE})],
        )
        .await?;
        insert(
            ch,
            "ProfileItemV3",
            &[json!({"projectId": project, "primaryEntityId": service, "primaryEntityType": "OpenTelemetry", "startTime": ch_time(*at, 110), "profileId": format!("profile-{n}"), "retentionDate": RETENTION_DATE})],
        )
        .await?;
        insert(
            ch,
            "ProfileSampleItemV3",
            &[json!({"projectId": project, "primaryEntityId": service, "primaryEntityType": "OpenTelemetry", "time": ch_time(*at, 111), "profileId": format!("profile-{n}"), "retentionDate": RETENTION_DATE})],
        )
        .await?;
        // A session sealed twice (the newest version counts) and one still
        // provisional (never billed until it is sealed).
        insert(
            ch,
            "RumSessionV1",
            &[
                json!({"projectId": project, "rumApplicationId": rum, "primaryEntityId": rum, "primaryEntityType": "RealUserMonitor", "sessionId": format!("s-{n}"), "startTime": ch_time(*at, 120), "version": 1, "isFinalized": true, "payloadBytes": 1000, "retentionDate": RETENTION_DATE}),
                json!({"projectId": project, "rumApplicationId": rum, "primaryEntityId": rum, "primaryEntityType": "RealUserMonitor", "sessionId": format!("s-{n}"), "startTime": ch_time(*at, 120), "version": 2, "isFinalized": true, "payloadBytes": 5000, "retentionDate": RETENTION_DATE}),
                json!({"projectId": project, "rumApplicationId": rum, "primaryEntityId": rum, "primaryEntityType": "RealUserMonitor", "sessionId": format!("live-{n}"), "startTime": ch_time(*at, 121), "version": 1, "isFinalized": false, "payloadBytes": 7000, "retentionDate": RETENTION_DATE}),
            ],
        )
        .await?;
    }
    Ok(())
}

/// The window filter of `column` over the UTC day `day`.
fn on_day(column: &str, day: NaiveDate) -> String {
    let next = day.succ_opt().unwrap_or(day);
    format!("{column} >= '{day} 00:00:00' AND {column} < '{next} 00:00:00'")
}

fn meter(
    pool: &PgPool,
    ch: &ClickHouseClient,
    billing: bool,
) -> Result<MeterTelemetryUsage, AnyError> {
    let mut deps = deps(pool).with_clickhouse(ch.clone());
    deps.billing_enabled = billing;
    Ok(MeterTelemetryUsage::from_deps(&deps).with_clock(Arc::new(FixedClock(now()?))))
}

#[tokio::test]
async fn usage_is_metered_for_each_day_of_the_week_from_what_clickhouse_holds() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(clickhouse_with(TELEMETRY_TABLES).await?);

    let project_id = seed_project(&pool, 20).await?;
    let service_id = seed_service(&pool, project_id, Some(30)).await?;
    let rum_application_id = seed_rum_application(&pool, project_id, 10).await?;
    let telemetry = Telemetry {
        project_id,
        service_id,
        monitor_id: Uuid::new_v4(),
        rum_application_id,
    };
    let yesterday = day(2026, 10, 22)?;
    let three_days_ago = day(2026, 10, 20)?;
    // Yesterday and three days ago are in the week; ten days ago and today
    // are never metered.
    let days = [
        at(2026, 10, 22, 0, 0)?,
        at(2026, 10, 20, 0, 0)?,
        at(2026, 10, 13, 0, 0)?,
        at(2026, 10, 23, 0, 0)?,
    ];
    write_telemetry(&ch, &telemetry, &days).await?;
    // A day whose only rows are a monitor's has nothing to meter.
    insert(
        &ch,
        "LogItemV3",
        &[json!({"projectId": project_id.to_string(), "primaryEntityId": telemetry.monitor_id.to_string(), "primaryEntityType": "Monitor", "time": ch_time(at(2026, 10, 18, 0, 0)?, 5), "body": "only the monitor", "retentionDate": RETENTION_DATE})],
    )
    .await?;
    // Another project's telemetry is its own.
    let other_project = seed_project(&pool, 15).await?;
    insert(
        &ch,
        "LogItemV3",
        &[json!({"projectId": other_project.to_string(), "primaryEntityId": other_project.to_string(), "primaryEntityType": "Unknown", "time": ch_time(at(2026, 10, 22, 0, 0)?, 5), "body": "elsewhere", "retentionDate": RETENTION_DATE})],
    )
    .await?;

    let job = meter(&pool, &ch, false)?;
    let result = run_job(&job, METER_TELEMETRY_USAGE, JobDeadline::none()).await??;
    assert!(
        result.summary.contains("done, 2 project(s) counted"),
        "{}",
        result.summary
    );

    let rows = usage_rows(&pool, project_id).await?;
    // Six products on each of the two days, one resource each; nothing of
    // the monitor, of ten days ago, of today, or of the monitor-only day.
    assert_eq!(rows.len(), 12, "{rows:#?}");
    assert!(rows.iter().all(|row| row.entity_id != telemetry.monitor_id));
    assert!(rows.iter().all(|row| !row.reported && row.cost == 0.0));

    let project = project_id.to_string();
    let service = service_id.to_string();
    for usage_day in [yesterday, three_days_ago] {
        let day_string = usage_day_string(usage_day);
        let of_service = |column: &str| {
            format!(
                "projectId = '{project}' AND primaryEntityId = '{service}' AND {}",
                on_day(column, usage_day)
            )
        };

        // Logs: the log records and the exceptions found in them.
        let logs = bytes_of(&ch, "LogItemV3", &of_service("time")).await?;
        let log_exceptions = bytes_of(
            &ch,
            "ExceptionItemV3",
            &format!(
                "{} AND attributes['exception.source'] = 'log'",
                of_service("time")
            ),
        )
        .await?;
        let row = the_row(&rows, "Logs", &day_string, service_id)?;
        assert_close(row.gb, gb(logs + log_exceptions), "Logs");
        assert_close(
            row.exception_gb.unwrap_or(-1.0),
            gb(log_exceptions),
            "Logs' exceptions",
        );
        assert_eq!(row.entity_type.as_deref(), Some("OpenTelemetry"));
        assert_eq!(row.retention, Some(30), "the service's own retention");
        assert_eq!(
            row.created_at,
            usage_day
                .and_hms_opt(0, 0, 0)
                .map(|t| t.and_utc())
                .unwrap_or_default()
        );

        // Traces: the spans, and every exception not found in a log.
        let spans = bytes_of(&ch, "SpanItemV3", &of_service("startTime")).await?;
        let span_exceptions = bytes_of(
            &ch,
            "ExceptionItemV3",
            &format!(
                "{} AND attributes['exception.source'] != 'log'",
                of_service("time")
            ),
        )
        .await?;
        let row = the_row(&rows, "Traces", &day_string, service_id)?;
        assert_close(row.gb, gb(spans + span_exceptions), "Traces");
        assert_close(
            row.exception_gb.unwrap_or(-1.0),
            gb(span_exceptions),
            "Traces' exceptions",
        );

        // Metrics: never OneUptime's own names.
        let metrics = bytes_of(
            &ch,
            "MetricItemV3",
            &format!(
                "{} AND name != 'oneuptime.telemetry.usage.bytes'",
                of_service("time")
            ),
        )
        .await?;
        let row = the_row(&rows, "Metrics", &day_string, service_id)?;
        assert_close(row.gb, gb(metrics), "Metrics");
        assert_eq!(row.exception_gb, None);

        let security = bytes_of(&ch, "SecurityEventItemV1", &of_service("time")).await?;
        assert_close(
            the_row(&rows, "Security Events", &day_string, service_id)?.gb,
            gb(security),
            "Security Events",
        );

        let profiles = bytes_of(&ch, "ProfileItemV3", &of_service("startTime")).await?
            + bytes_of(&ch, "ProfileSampleItemV3", &of_service("time")).await?;
        assert_close(
            the_row(&rows, "Profiles", &day_string, service_id)?.gb,
            gb(profiles),
            "Profiles",
        );

        // Session replay: each finalized session's newest payload, kept for
        // the application's replay retention (10 days -> 14).
        let row = the_row(&rows, "Session Replay", &day_string, rum_application_id)?;
        assert_close(row.gb, gb(5000.0), "Session Replay");
        assert_eq!(row.entity_type.as_deref(), Some("RealUserMonitor"));
        assert_eq!(row.retention, Some(14));
    }

    // The other project's usage, unattributed, at its default retention.
    let others = usage_rows(&pool, other_project).await?;
    assert_eq!(others.len(), 1, "{others:#?}");
    assert_eq!(others[0].entity_id, other_project);
    assert_eq!(others[0].entity_type.as_deref(), Some("Unknown"));
    assert_eq!(others[0].retention, Some(15));
    assert_eq!(others[0].day, "Oct 22, 2026");

    // A second run finds every day metered, and writes nothing.
    let again = run_job(&job, METER_TELEMETRY_USAGE, JobDeadline::none()).await??;
    assert_eq!(again.records_processed, 0, "{}", again.summary);
    assert_eq!(usage_rows(&pool, project_id).await?.len(), 12);
    Ok(())
}

async fn a_day_with_usage_rows_is_never_staged_again_and_a_missed_day_is(
    ch: &ClickHouseClient,
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool, 15).await?;
    let service_id = seed_service(&pool, project_id, None).await?;
    for days_ago in 1..=3 {
        insert(
            ch,
            "LogItemV3",
            &[json!({"projectId": project_id.to_string(), "primaryEntityId": service_id.to_string(), "primaryEntityType": "OpenTelemetry", "time": ch_time(now()? - Duration::days(days_ago), 0), "body": "x".repeat(200), "retentionDate": RETENTION_DATE})],
        )
        .await?;
    }
    // Yesterday's logs were staged already, by billing or an earlier run.
    let staged_day = usage_day_string(day(2026, 10, 22)?);
    sqlx::query(
        r#"INSERT INTO "TelemetryUsageBilling" (version, "projectId", day, "productType", "dataIngestedInGB", "totalCostInUSD", "primaryEntityId", "createdAt")
           VALUES (1, $1, $2, 'Logs', 0.5, 0, $3, '2026-10-22T00:00:00Z')"#,
    )
    .bind(project_id)
    .bind(&staged_day)
    .bind(service_id)
    .execute(&pool)
    .await?;

    let job = meter(&pool, ch, false)?;
    let first = run_job(&job, METER_TELEMETRY_USAGE, JobDeadline::none()).await??;
    assert_eq!(first.records_processed, 2, "{}", first.summary);
    let rows = usage_rows(&pool, project_id).await?;
    let days: Vec<(&str, f64)> = rows.iter().map(|row| (row.day.as_str(), row.gb)).collect();
    assert_eq!(days.len(), 3, "{rows:#?}");
    assert_eq!(
        days[2],
        ("Oct 22, 2026", 0.5),
        "the staged day is left as it was"
    );
    assert_eq!(days[0].0, "Oct 20, 2026");
    assert_eq!(days[1].0, "Oct 21, 2026");
    // The project's default retention, where the service has none.
    assert!(rows.iter().take(2).all(|row| row.retention == Some(15)));
    Ok(())
}

async fn with_billing_on_the_billing_report_stages_each_product_at_its_price(
    ch: &ClickHouseClient,
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool, 3).await?;
    let service_id = seed_service(&pool, project_id, Some(30)).await?;
    let rum_application_id = seed_rum_application(&pool, project_id, 1).await?;
    let telemetry = Telemetry {
        project_id,
        service_id,
        monitor_id: Uuid::new_v4(),
        rum_application_id,
    };
    write_telemetry(ch, &telemetry, &[at(2026, 10, 22, 0, 0)?]).await?;

    // The daily job leaves usage to it: what it staged would be charged whoever pays.
    let job = meter(&pool, ch, true)?;
    let skipped = run_job(&job, METER_TELEMETRY_USAGE, JobDeadline::none()).await??;
    assert!(
        skipped.summary.contains("billing stages telemetry usage"),
        "{}",
        skipped.summary
    );
    assert!(usage_rows(&pool, project_id).await?.is_empty());

    let staging = UsageStaging {
        pool: &pool,
        clickhouse: ch,
    };
    for product in UsageProduct::ALL {
        staging
            .stage_unstaged_days(project_id, product, None, UsageCost::Billed, now()?)
            .await?;
    }
    let rows = usage_rows(&pool, project_id).await?;
    assert_eq!(rows.len(), 6, "{rows:#?}");
    let by_product: BTreeMap<&str, &UsageRow> =
        rows.iter().map(|row| (row.product.as_str(), row)).collect();
    // 0.10 per GB for 15 days, never under 7; the service keeps 30 days.
    let logs = by_product.get("Logs").ok_or("logs")?;
    assert_close(logs.cost, logs.gb * 30.0 * 0.1 / 15.0, "Logs' cost");
    // Session replay: 2.00 per GB for 15 days, kept a day.
    let replay = by_product.get("Session Replay").ok_or("replay")?;
    assert_eq!(replay.retention, Some(1));
    assert_close(
        replay.cost,
        replay.gb * 1.0 * 2.0 / 15.0,
        "Session Replay's cost",
    );
    assert!(rows.iter().all(|row| row.cost > 0.0 && !row.reported));
    Ok(())
}

/// Telemetry is billed for the days it is kept, none for less than 7: a type, a severity or a status
/// that is kept shorter than the rest, and one that is kept longer. What OneUptime keeps longer by
/// itself costs what the rest does. A row of usage says how long its bytes are kept, on average, and
/// a day that is counted keeps its price (#17989).
async fn telemetry_is_billed_for_the_days_it_is_kept(ch: &ClickHouseClient) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool, 30).await?;
    let api = seed_service(&pool, project_id, None).await?;
    let web = seed_service(&pool, project_id, Some(10)).await?;
    let counted = seed_service(&pool, project_id, None).await?;
    let app = seed_rum_application(&pool, project_id, 7).await?;
    let device = Uuid::new_v4();
    let days_by_type = json!({
        "logs": { "default": 14, "bySeverity": { "Error": 90 } },
        "traces": { "byStatus": { "1": 3, "2": 60 } },
        "metrics": { "default": 60 },
    });
    for change in [
        format!(
            r#"UPDATE "Project" SET "telemetryRetentionConfig" = '{days_by_type}' WHERE "_id" = '{project_id}'"#
        ),
        format!(
            r#"UPDATE "Service" SET "telemetryRetentionConfig" = '{{"logs": {{"bySeverity": {{"Fatal": 120}}}}}}' WHERE "_id" = '{web}'"#
        ),
        format!(
            r#"UPDATE "RumApplication" SET "retainTelemetryDataForDays" = 45 WHERE "_id" = '{app}'"#
        ),
    ] {
        write_unchecked(&pool, &change).await?;
    }
    // As ingest stamps what it stores, in a year whose rows are not deleted yet.
    let arrived = at(2098, 1, 1, 10, 0)?;
    let of = |sender: Uuid, kept_days: i64, minute: i64, more: Value| {
        let time = ch_time(at(2026, 10, 22, 0, 0)?, minute);
        let mut row = json!({
            "projectId": project_id, "primaryEntityId": sender, "primaryEntityType": "OpenTelemetry",
            "time": time, "startTime": time, "endTime": time,
            "createdAt": arrived.format("%Y-%m-%d %H:%M:%S").to_string(),
            "retentionDate": (arrived + Duration::days(kept_days)).format("%Y-%m-%d %H:%M:%S").to_string(),
        });
        if let (Some(row), Some(more)) = (row.as_object_mut(), more.as_object()) {
            row.extend(more.clone());
        }
        Ok::<_, AnyError>(row)
    };
    let log = |severity: &str, length: usize| json!({ "severityText": severity, "body": "x".repeat(length) });
    let of_app = json!({ "primaryEntityType": "RealUserMonitor", "body": "x" });
    let logs = [
        // The project keeps logs for 14 days, errors among them for 90.
        of(api, 14, 1, log("Information", 700))?,
        of(api, 14, 2, log("Debug", 900))?,
        of(api, 90, 3, log("Error", 300))?,
        // A service of its own days, a row of it that does not say when it arrived, and its fatal
        // logs, which it keeps longer.
        of(web, 10, 4, json!({}))?,
        of(web, 20, 5, json!({ "createdAt": "1970-01-01 00:00:00" }))?,
        of(web, 120, 6, log("Fatal", 200))?,
        // An application of its own days, and a row that is kept longer than anybody has set.
        of(app, 45, 7, of_app.clone())?,
        of(app, 400, 8, of_app)?,
        // A log of the day before, whose logs are counted already.
        of(counted, 90, -600, log("Error", 400))?,
    ];
    insert(ch, "LogItemV3", &logs).await?;
    // Exceptions are kept as long as the log and the span they were found in.
    let found_in = |source: &str| json!({ "message": "no such order", "stackTrace": "at order()", "attributes": { "exception.source": source } });
    let exceptions = [
        of(api, 90, 9, found_in("log"))?,
        of(api, 60, 10, found_in("span"))?,
    ];
    insert(ch, "ExceptionItemV3", &exceptions).await?;
    // Spans that ended well are kept for 3 days, those that failed for 60.
    let spans = [
        of(
            api,
            3,
            11,
            json!({ "traceId": "t-1", "spanId": "s-1", "statusCode": 1 }),
        )?,
        of(
            api,
            60,
            12,
            json!({ "traceId": "t-2", "spanId": "s-2", "statusCode": 2 }),
        )?,
        of(
            api,
            30,
            13,
            json!({ "traceId": "t-3", "spanId": "s-3", "statusCode": 0 }),
        )?,
    ];
    insert(ch, "SpanItemV3", &spans).await?;
    // Metrics are kept for 60 days, and a network device's as long as those of monitors.
    let of_device =
        json!({ "primaryEntityType": "NetworkDevice", "name": "device.online", "value": 1.0 });
    let metrics = [
        of(
            api,
            60,
            14,
            json!({ "name": "http.server.duration", "value": 12.5 }),
        )?,
        of(device, 50, 15, of_device)?,
    ];
    insert(ch, "MetricItemV3", &metrics).await?;
    let counted_day = day(2026, 10, 21)?;
    sqlx::query(
        r#"INSERT INTO "TelemetryUsageBilling" (version, "projectId", day, "productType", "dataIngestedInGB", "totalCostInUSD", "retainTelemetryDataForDays", "primaryEntityId", "createdAt")
           VALUES (1, $1, $2, 'Logs', 2, 0.4, 90, $3, '2026-10-21T00:00:00Z')"#,
    )
    .bind(project_id)
    .bind(usage_day_string(counted_day))
    .bind(counted)
    .execute(&pool)
    .await?;

    let staging = UsageStaging {
        pool: &pool,
        clickhouse: ch,
    };
    for product in [
        UsageProduct::Logs,
        UsageProduct::Traces,
        UsageProduct::Metrics,
    ] {
        staging
            .stage_unstaged_days(project_id, product, None, UsageCost::Billed, now()?)
            .await?;
    }
    let rows = usage_rows(&pool, project_id).await?;
    let row_of = |product: &str, sender: Uuid| the_row(&rows, product, "Oct 22, 2026", sender);
    let held = async |table: &str, sender: Uuid, kept_days: i64| {
        let until = (arrived + Duration::days(kept_days)).format("%Y-%m-%d %H:%M:%S");
        let rows = format!("primaryEntityId = '{sender}' AND retentionDate = '{until}'");
        Ok::<_, AnyError>(gb(bytes_of(ch, table, &rows).await?))
    };
    let price = |gb: f64, days: f64| gb * days * 0.1 / 15.0;

    let row = row_of("Logs", api)?;
    let most = held("LogItemV3", api, 14).await?;
    let errors = held("LogItemV3", api, 90).await?;
    let exception = held("ExceptionItemV3", api, 90).await?;
    let all = most + errors + exception;
    assert_close(row.gb, all, "the service's logs");
    assert_close(
        row.cost,
        price(most, 14.0) + price(errors, 90.0) + price(exception, 30.0),
        "their cost",
    );
    let average = (most * 14.0 + (errors + exception) * 90.0) / all;
    assert_eq!(row.retention, Some(average.round() as i32));

    let row = row_of("Traces", api)?;
    let well = held("SpanItemV3", api, 3).await?;
    let failed = held("SpanItemV3", api, 60).await?;
    let others = held("SpanItemV3", api, 30).await?;
    let exception = held("ExceptionItemV3", api, 60).await?;
    assert_close(
        row.cost,
        price(well, 7.0) + price(failed, 60.0) + price(others + exception, 30.0),
        "the spans' cost",
    );

    let row = row_of("Logs", web)?;
    let most = held("LogItemV3", web, 10).await? + held("LogItemV3", web, 20).await?;
    let fatal = held("LogItemV3", web, 120).await?;
    assert_close(
        row.cost,
        price(most, 10.0) + price(fatal, 120.0),
        "the other service's cost",
    );
    let average = (most * 10.0 + fatal * 120.0) / (most + fatal);
    assert_eq!(row.retention, Some(average.round() as i32));

    for (product, sender, days) in [
        ("Logs", app, 45.0),
        ("Metrics", api, 60.0),
        ("Metrics", device, 30.0),
    ] {
        let row = row_of(product, sender)?;
        assert_close(row.cost, price(row.gb, days), product);
    }
    assert_eq!(row_of("Metrics", device)?.retention, Some(50));

    // The day that was counted before costs what it did, also when its rows are read again.
    let row = the_row(&rows, "Logs", "Oct 21, 2026", counted)?;
    assert_eq!((row.gb, row.cost), (2.0, 0.4));
    write_unchecked(
        &pool,
        &format!(
            r#"UPDATE "Project" SET "telemetryRetentionConfig" = NULL WHERE "_id" = '{project_id}'"#
        ),
    )
    .await?;
    for usage_day in [counted_day, day(2026, 10, 22)?] {
        let written = staging
            .stage_usage_of_day(project_id, UsageProduct::Logs, usage_day, UsageCost::Billed)
            .await?;
        assert_eq!(written, 0, "{usage_day}");
    }
    assert_eq!(usage_rows(&pool, project_id).await?, rows);
    Ok(())
}

async fn a_run_skips_while_another_holds_its_lock_and_stops_at_its_deadline(
    ch: &ClickHouseClient,
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool, 15).await?;
    insert(
        ch,
        "LogItemV3",
        &[json!({"projectId": project_id.to_string(), "primaryEntityId": project_id.to_string(), "primaryEntityType": "Unknown", "time": ch_time(now()? - Duration::days(1), 0), "body": "x", "retentionDate": RETENTION_DATE})],
    )
    .await?;
    let job = meter(&pool, ch, false)?;

    // Another run holds the lock: this one counts nothing.
    let semaphore = Semaphore::in_process();
    let held = semaphore
        .lock(LockRequest::new(RUN_LOCK_NAMESPACE, METER_TELEMETRY_USAGE))
        .await?;
    let skipped = run_job(&job, METER_TELEMETRY_USAGE, JobDeadline::none()).await??;
    assert!(
        skipped.summary.contains("already counting usage"),
        "{}",
        skipped.summary
    );
    semaphore.release(&held).await?;
    assert!(usage_rows(&pool, project_id).await?.is_empty());

    // A run whose deadline has passed starts nothing.
    let stopped = run_job(&job, METER_TELEMETRY_USAGE, passed_deadline()).await??;
    assert!(
        stopped.summary.contains("deadline, 0 project(s)"),
        "{}",
        stopped.summary
    );
    assert!(usage_rows(&pool, project_id).await?.is_empty());

    // Once free, the run counts the day.
    run_job(&job, METER_TELEMETRY_USAGE, JobDeadline::none()).await??;
    assert_eq!(usage_rows(&pool, project_id).await?.len(), 1);
    Ok(())
}

async fn a_project_without_exceptions_has_none_and_a_day_before_the_cutoff_is_not_staged(
    ch: &ClickHouseClient,
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool, 15).await?;
    let yesterday = now()? - Duration::days(1);
    insert(
        ch,
        "LogItemV3",
        &[
            json!({"projectId": project_id.to_string(), "primaryEntityId": project_id.to_string(), "primaryEntityType": "Unknown", "time": ch_time(yesterday, 0), "body": "a", "retentionDate": RETENTION_DATE}),
            json!({"projectId": project_id.to_string(), "primaryEntityId": project_id.to_string(), "primaryEntityType": "Unknown", "time": ch_time(yesterday, 1), "body": "b", "retentionDate": RETENTION_DATE}),
        ],
    )
    .await?;
    let staging = UsageStaging {
        pool: &pool,
        clickhouse: ch,
    };
    let written = staging
        .stage_unstaged_days(
            project_id,
            UsageProduct::Logs,
            None,
            UsageCost::Free,
            now()?,
        )
        .await?;
    assert_eq!(written, 1);
    let rows = usage_rows(&pool, project_id).await?;
    let logs = bytes_of(ch, "LogItemV3", &format!("projectId = '{project_id}'")).await?;
    assert_close(rows[0].gb, gb(logs), "the two logs");
    // Exceptions are part of Logs: none here, a part of nothing.
    assert_eq!(rows[0].exception_gb, Some(0.0));

    // A day before the billing cutoff is never staged.
    let other = seed_project(&pool, 15).await?;
    insert(
        ch,
        "LogItemV3",
        &[json!({"projectId": other.to_string(), "primaryEntityId": other.to_string(), "primaryEntityType": "Unknown", "time": ch_time(yesterday, 0), "body": "a", "retentionDate": RETENTION_DATE})],
    )
    .await?;
    let none = staging
        .stage_unstaged_days(
            other,
            UsageProduct::Logs,
            Some(now()?),
            UsageCost::Billed,
            now()?,
        )
        .await?;
    assert_eq!(none, 0);
    assert!(usage_rows(&pool, other).await?.is_empty());
    Ok(())
}

/// ClickHouse works out the keys of a row's attributes (#12622). Of two projects that sent the
/// same, one with the keys in its rows and one without, each is billed for as much of each product.
async fn every_product_is_billed_as_when_rows_came_with_the_keys_of_their_attributes(
    ch: &ClickHouseClient,
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let at = ch_time(now()? - Duration::days(1), 0);
    let attributes = json!({"http.route": "/checkout", "größe": "XL", "empty": ""});
    let sent = [
        (
            "LogItemV3",
            json!({"time": at, "body": "checkout failed", "attributes": attributes}),
        ),
        (
            "ExceptionItemV3",
            json!({"time": at, "message": "in a log", "attributes": {"exception.source": "log"}}),
        ),
        (
            "SpanItemV3",
            json!({"startTime": at, "endTime": at, "name": "POST", "attributes": attributes}),
        ),
        (
            "ExceptionItemV3",
            json!({"time": at, "message": "in a span", "attributes": {"exception.source": "span"}}),
        ),
        (
            "MetricItemV3",
            json!({"time": at, "name": "http.server.duration", "value": 12.5, "attributes": attributes}),
        ),
        (
            "SecurityEventItemV1",
            json!({"time": at, "message": "login refused", "attributes": attributes}),
        ),
        (
            "ProfileItemV3",
            json!({"startTime": at, "profileId": "profile", "attributes": attributes}),
        ),
        (
            "ProfileSampleItemV3",
            json!({"time": at, "profileId": "profile", "labels": {"thread": "1"}}),
        ),
    ];
    let mut projects = Vec::new();
    for with_keys in [true, false] {
        let project = seed_project(&pool, 15).await?;
        for (table, row) in &sent {
            let mut row = row.clone();
            row["projectId"] = json!(project.to_string());
            row["primaryEntityId"] = json!(project.to_string());
            row["primaryEntityType"] = json!("Unknown");
            row["retentionDate"] = json!(RETENTION_DATE);
            let attributes = row["attributes"].as_object().filter(|_| with_keys);
            if let Some(attributes) = attributes {
                row["attributeKeys"] = attributes.keys().cloned().collect();
            }
            insert(ch, table, &[row]).await?;
        }
        projects.push(project);
    }

    let job = meter(&pool, ch, false)?;
    run_job(&job, METER_TELEMETRY_USAGE, JobDeadline::none()).await??;
    let mut billed = Vec::new();
    for project in projects {
        let usage = usage_rows(&pool, project).await?.into_iter();
        let of_products = usage.map(|row| (row.product, row.gb, row.exception_gb));
        billed.push(of_products.collect::<Vec<_>>());
    }
    let products: Vec<&str> = billed[0].iter().map(|(name, ..)| name.as_str()).collect();
    assert_eq!(
        products,
        ["Logs", "Metrics", "Profiles", "Security Events", "Traces"]
    );
    assert!(billed[0].iter().all(|(_, gb, _)| *gb > 0.0), "{billed:?}");
    assert_eq!(billed[0], billed[1]);
    Ok(())
}

/// A sample of a profile may be stored without the frames of its call stack, which
/// `ProfileStackV1` then holds once for all of them (#12728). It is billed as it was sent: two
/// projects that sent the same pay the same, whether their samples have their frames or not, for
/// each service and for each time that it keeps them.
async fn a_sample_is_billed_as_it_was_sent_wherever_its_frames_are(
    ch: &ClickHouseClient,
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let arrived = at(2098, 1, 1, 10, 0)?;
    let written = |time: DateTime<Utc>| time.format("%Y-%m-%d %H:%M:%S").to_string();
    let cart: &[&str] = &["cart@shop.js:10", "main@shop.js:1"];
    let pay: &[&str] = &[
        "größe@bezahlen.js:7",
        "",
        "cart@shop.js:10",
        "main@shop.js:1",
    ];
    // Its hash may be another stack's, so its samples always keep their frames.
    let joined: &[&str] = &["operator|@shop.cpp:3"];
    let none: &[&str] = &[];
    let [shop, bank] = [Uuid::new_v4(), Uuid::new_v4()];
    // By whom, for how many days, how often, and with which frames.
    let sent = [
        (shop, 14, 3, cart),
        (shop, 30, 2, cart),
        (shop, 30, 5, pay),
        (shop, 14, 1, joined),
        (bank, 30, 4, pay),
        (bank, 30, 2, none),
    ];
    let mut projects = Vec::new();
    for with_frames in [true, false] {
        let project = seed_project(&pool, 30).await?;
        let mut samples = Vec::new();
        for (sender, kept_days, times, frames) in sent {
            let keeps_frames = with_frames || frames == joined;
            // Some of the day before and of the day after, whose usage is another day's.
            for minute in (0..times).chain([-60, 24 * 60]) {
                samples.push(json!({
                    "projectId": project, "primaryEntityId": sender,
                    "primaryEntityType": "OpenTelemetry", "profileId": "cpu", "value": 1,
                    "time": ch_time(at(2026, 10, 22, 0, 0)?, minute),
                    "createdAt": written(arrived),
                    "retentionDate": written(arrived + Duration::days(kept_days)),
                    "stacktrace": if keeps_frames { frames } else { none },
                    "stacktraceHash": frames.join("|"), "frameTypes": vec!["js"; frames.len()],
                }));
            }
        }
        insert(ch, "ProfileSampleItemV3", &samples).await?;
        // Two servers have stored them. Another project's stack of the same hash is another one.
        let stack = |project: Uuid, hash_of: &[&str], frames: &[&str]| {
            json!({
                "projectId": project, "stacktraceHash": hash_of.join("|"), "stacktrace": frames,
                "retentionDate": RETENTION_DATE,
            })
        };
        for _ in 0..2 {
            let stacks = [
                stack(project, cart, cart),
                stack(project, pay, pay),
                stack(Uuid::new_v4(), cart, &["another@place.js:1"; 9]),
            ];
            insert(ch, "ProfileStackV1", &stacks).await?;
        }
        projects.push(project);
    }

    let staging = UsageStaging {
        pool: &pool,
        clickhouse: ch,
    };
    let mut billed = Vec::new();
    let mut held = Vec::new();
    for project in projects {
        let that_day = on_day("time", day(2026, 10, 22)?);
        let of = |sender| {
            format!("projectId = '{project}' AND primaryEntityId = '{sender}' AND {that_day}")
        };
        held.push([
            gb(bytes_of(ch, "ProfileSampleItemV3", &of(shop)).await?),
            gb(bytes_of(ch, "ProfileSampleItemV3", &of(bank)).await?),
        ]);
        staging
            .stage_unstaged_days(
                project,
                UsageProduct::Profiles,
                None,
                UsageCost::Billed,
                now()?,
            )
            .await?;
        let rows = usage_rows(&pool, project).await?;
        let mut usage = Vec::new();
        for sender in [shop, bank] {
            let row = the_row(&rows, "Profiles", "Oct 22, 2026", sender)?;
            usage.push((row.gb, row.cost, row.retention));
        }
        billed.push(usage);
    }
    assert!(
        held[1][0] < held[0][0] && held[1][1] < held[0][1],
        "{held:?}"
    );
    for (row, held) in billed[0].iter().zip(held[0]) {
        assert_close(row.0, held, "with its frames");
        assert!(row.1 > 0.0, "{row:?}");
    }
    assert_eq!(billed[0], billed[1]);
    Ok(())
}

/// The catch-up, billing, the run's turns and the billing cutoff,
/// each over a PostgreSQL of its own and one ClickHouse.
#[tokio::test]
async fn staging_catches_up_bills_at_each_price_and_takes_turns() -> TestResult {
    let (_chdb, ch) = ou_testkit::or_skip!(clickhouse_with(TELEMETRY_TABLES).await?);
    a_day_with_usage_rows_is_never_staged_again_and_a_missed_day_is(&ch).await?;
    with_billing_on_the_billing_report_stages_each_product_at_its_price(&ch).await?;
    telemetry_is_billed_for_the_days_it_is_kept(&ch).await?;
    a_run_skips_while_another_holds_its_lock_and_stops_at_its_deadline(&ch).await?;
    a_project_without_exceptions_has_none_and_a_day_before_the_cutoff_is_not_staged(&ch).await?;
    every_product_is_billed_as_when_rows_came_with_the_keys_of_their_attributes(&ch).await?;
    a_sample_is_billed_as_it_was_sent_wherever_its_frames_are(&ch).await?;
    Ok(())
}

#[tokio::test]
async fn meter_handles_missing_clickhouse_failures_and_error_display() -> TestResult {
    assert_eq!(MeterStopReason::LostLock.as_str(), "lost-lock");
    assert!(StagingError::ClickHouse("boom".into())
        .to_string()
        .contains("ClickHouse: boom"));
    assert!(StagingError::BadResource("nope".into())
        .to_string()
        .contains("not a UUID"));

    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let no_ch = MeterTelemetryUsage::from_deps(&deps(&pool));
    assert!(run_job(&no_ch, METER_TELEMETRY_USAGE, JobDeadline::none())
        .await?
        .is_err());

    let _project = seed_project(&pool, 15).await?;
    let bad_ch = unreachable_clickhouse()?;
    let staging = UsageStaging {
        pool: &pool,
        clickhouse: &bad_ch,
    };
    let summary = meter_all_projects(&staging, now()?, &|| None).await?;
    assert!(summary.failures >= 1, "{summary:?}");

    let bad_pool = unreachable_pool()?;
    let bad_job = MeterTelemetryUsage::from_deps(&deps(&bad_pool).with_clickhouse(bad_ch));
    assert!(
        run_job(&bad_job, METER_TELEMETRY_USAGE, JobDeadline::none())
            .await?
            .is_err()
    );
    Ok(())
}
