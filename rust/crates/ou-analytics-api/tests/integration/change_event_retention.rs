//! A row made through `POST /api/<table>` is kept as long as its table's Node service kept it:
//! a change event (`ChangeEventService`, #14465) naming no resource a year, one of a resource as
//! long as that resource keeps its metrics - its own setting, else its project's, held to the
//! project's maximum; a log, a span, a metric, an exception, a profile and a security event as long
//! as the resource it names keeps its kind of telemetry (`TelemetryRowRetention`, #14676); a
//! Kubernetes cost allocation its cluster's retention from its window's start; a monitor log the
//! installation's monitor log retention.
use crate::common::{
    owner_headers, send_json, smallest_row, HeaderCallers, MockClickHouse, TEST_TENANT_ID,
};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Utc};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_telemetry::kept_times::keep_fixed_times;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const OTHER_PROJECT: &str = "22222222-2222-4222-8222-222222222222";
/// Keeps its telemetry 30 days.
const CHECKOUT: &str = "a1111111-1111-4111-8111-111111111111";
/// Keeps its telemetry 30 days, and its metrics 7.
const BILLING: &str = "a2222222-2222-4222-8222-222222222222";
/// Keeps nothing of its own.
const SEARCH: &str = "a3333333-3333-4333-8333-333333333333";
/// Another project's service, keeping its telemetry 90 days.
const THEIRS: &str = "a4444444-4444-4444-8444-444444444444";
/// A host keeping its telemetry 50 days.
const WEB_01: &str = "a5555555-5555-4555-8555-555555555555";
const DAY_SECONDS: i64 = 86_400;

/// The test project keeps telemetry 20 days and metrics 40; the server keeps nothing longer than
/// 45 days.
async fn seed(pool: &PgPool) -> TestResult {
    for (project, slug, days, config) in [
        (
            TEST_TENANT_ID,
            "ours",
            20,
            Some(json!({ "metrics": { "default": 40 } })),
        ),
        (OTHER_PROJECT, "theirs", 15, None),
    ] {
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug, "defaultTelemetryRetentionInDays", "telemetryRetentionConfig")
               VALUES ($1, 1, $2, $2, $3, $4)"#,
        )
        .bind(Uuid::parse_str(project)?)
        .bind(slug)
        .bind(days)
        .bind(config)
        .execute(pool)
        .await?;
    }
    for (service, project, name, days, config) in [
        (CHECKOUT, TEST_TENANT_ID, "checkout", Some(30), None),
        (
            BILLING,
            TEST_TENANT_ID,
            "billing",
            Some(30),
            Some(json!({ "metrics": { "default": 7 }, "logs": { "default": 90 } })),
        ),
        (SEARCH, TEST_TENANT_ID, "search", None, None),
        (THEIRS, OTHER_PROJECT, "theirs", Some(90), None),
    ] {
        sqlx::query(
            r#"INSERT INTO "Service" (_id, version, "projectId", name, slug, "retainTelemetryDataForDays", "telemetryRetentionConfig")
               VALUES ($1, 1, $2, $3, $3, $4, $5)"#,
        )
        .bind(Uuid::parse_str(service)?)
        .bind(Uuid::parse_str(project)?)
        .bind(name)
        .bind(days)
        .bind(config)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "Host" (_id, version, "projectId", name, slug, "hostIdentifier", "retainTelemetryDataForDays")
           VALUES ($1, 1, $2, 'web-01', 'web-01', 'web-01', 50)"#,
    )
    .bind(Uuid::parse_str(WEB_01)?)
    .bind(Uuid::parse_str(TEST_TENANT_ID)?)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" (_id, version, "maxTelemetryRetentionInDays") VALUES ($1, 1, 45)
           ON CONFLICT (_id) DO UPDATE SET "maxTelemetryRetentionInDays" = EXCLUDED."maxTelemetryRetentionInDays""#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    Ok(())
}

fn routes(
    mock: &MockClickHouse,
    pool: Option<&PgPool>,
) -> Result<Router, Box<dyn std::error::Error>> {
    let client = ClickHouseClient::new(ClickHouseConfig::new(mock.url.clone()))?;
    let state = AnalyticsApiState::new(client, Arc::new(HeaderCallers));
    let state = match pool {
        Some(pool) => state.with_pg_pool(pool.clone()),
        None => state,
    };
    Ok(analytics_router(Arc::new(state)))
}

/// Creates a change event of `entity` (none: of the project), and answers how long after it was
/// written it stops being kept, in seconds.
async fn kept_seconds(
    router: &Router,
    entity: Option<(&str, &str)>,
) -> Result<i64, Box<dyn std::error::Error>> {
    let mut data = json!({
        "time": "2026-12-16 10:00:00.000000000",
        "eventType": "deployment",
        "title": "Deploy v1",
        "attributes": {},
        "attributeKeys": [],
    });
    if let Some((id, kind)) = entity {
        data["primaryEntityId"] = json!(id);
        data["primaryEntityType"] = json!(kind);
    }
    let (status, body) = send_json(
        router,
        Method::POST,
        "/change-events",
        &owner_headers(),
        Some(json!({ "data": data })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let created: Value = serde_json::from_str(&body)?;
    let at = |column: &str| -> Result<DateTime<Utc>, Box<dyn std::error::Error>> {
        let value = created[column]["value"]
            .as_str()
            .ok_or(format!("{column}: {body}"))?;
        Ok(DateTime::parse_from_rfc3339(value)?.with_timezone(&Utc))
    };
    Ok((at("retentionDate")? - at("createdAt")?).num_seconds())
}

#[tokio::test]
async fn a_change_event_is_kept_as_long_as_what_it_marks() -> TestResult {
    keep_fixed_times();
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = routes(&mock, Some(&pool))?;

    // A project-wide change, a year.
    assert_eq!(kept_seconds(&router, None).await?, 365 * DAY_SECONDS);
    // A service's: its own days, or its metrics' when it sets them, under the server's maximum.
    assert_eq!(
        kept_seconds(&router, Some((CHECKOUT, "OpenTelemetry"))).await?,
        30 * DAY_SECONDS
    );
    assert_eq!(
        kept_seconds(&router, Some((BILLING, "OpenTelemetry"))).await?,
        7 * DAY_SECONDS
    );
    // A service that keeps nothing of its own keeps its project's metrics.
    assert_eq!(
        kept_seconds(&router, Some((SEARCH, "OpenTelemetry"))).await?,
        40 * DAY_SECONDS
    );
    // Another project's service is no resource of this project's.
    assert_eq!(
        kept_seconds(&router, Some((THEIRS, "OpenTelemetry"))).await?,
        40 * DAY_SECONDS
    );
    // A host keeps its own days, held to the server's maximum ...
    assert_eq!(
        kept_seconds(&router, Some((WEB_01, "Host"))).await?,
        45 * DAY_SECONDS
    );
    // ... unless the project lifts it.
    sqlx::query(r#"UPDATE "Project" SET "maxTelemetryRetentionInDays" = 0 WHERE _id = $1"#)
        .bind(Uuid::parse_str(TEST_TENANT_ID)?)
        .execute(&pool)
        .await?;
    assert_eq!(
        kept_seconds(&router, Some((WEB_01, "Host"))).await?,
        50 * DAY_SECONDS
    );
    // A kind of record that keeps no retention of its own keeps its project's metrics.
    assert_eq!(
        kept_seconds(&router, Some((WEB_01, "Monitor"))).await?,
        40 * DAY_SECONDS
    );
    Ok(())
}

#[tokio::test]
async fn without_postgres_a_change_of_a_resource_keeps_the_routes_default() -> TestResult {
    keep_fixed_times();
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = routes(&mock, None)?;
    assert_eq!(kept_seconds(&router, None).await?, 365 * DAY_SECONDS);
    // An empty resource is none, as Node read it (`!changeEvent.primaryEntityId`).
    assert_eq!(
        kept_seconds(&router, Some(("", "OpenTelemetry"))).await?,
        365 * DAY_SECONDS
    );
    assert_eq!(
        kept_seconds(&router, Some((CHECKOUT, "OpenTelemetry"))).await?,
        15 * DAY_SECONDS
    );
    Ok(())
}

/// Keeps its own retention by severity, status and kind, and 30 days otherwise.
const PAYMENTS: &str = "a6666666-6666-4666-8666-666666666666";
/// A cluster keeping its telemetry 9 days.
const CLUSTER: &str = "a7777777-7777-4777-8777-777777777777";

async fn seed_kinds(pool: &PgPool) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "Service" (_id, version, "projectId", name, slug, "retainTelemetryDataForDays", "telemetryRetentionConfig")
           VALUES ($1, 1, $2, 'payments', 'payments', 30, $3)"#,
    )
    .bind(Uuid::parse_str(PAYMENTS)?)
    .bind(Uuid::parse_str(TEST_TENANT_ID)?)
    .bind(json!({
        "logs": { "bySeverity": { "Error": 10 } },
        "traces": { "byStatus": { "2": 12 } },
        "profiles": { "default": 3 },
        "securityEvents": { "default": 4 }
    }))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" (_id, version, "projectId", name, slug, "clusterIdentifier", "retainTelemetryDataForDays")
           VALUES ($1, 1, $2, 'prod', 'prod', 'prod', 9)"#,
    )
    .bind(Uuid::parse_str(CLUSTER)?)
    .bind(Uuid::parse_str(TEST_TENANT_ID)?)
    .execute(pool)
    .await?;
    Ok(())
}

/// Creates a row at `path` with `data` of its columns: the row created, or the status and body it
/// was refused with.
async fn create(
    router: &Router,
    path: &str,
    data: Value,
) -> Result<Result<Value, (StatusCode, String)>, Box<dyn std::error::Error>> {
    let (status, body) = send_json(
        router,
        Method::POST,
        path,
        &owner_headers(),
        Some(json!({ "data": smallest_row(path, data) })),
    )
    .await?;
    if status != StatusCode::OK {
        return Ok(Err((status, body)));
    }
    Ok(Ok(serde_json::from_str(&body)?))
}

fn date_of(created: &Value, column: &str) -> Result<DateTime<Utc>, Box<dyn std::error::Error>> {
    let value = created[column]["value"]
        .as_str()
        .ok_or(format!("{column}: {created}"))?;
    Ok(DateTime::parse_from_rfc3339(value)?.with_timezone(&Utc))
}

/// How many days after it was written a row made at `path` with `data` stops being kept.
async fn kept_days(
    router: &Router,
    path: &str,
    data: Value,
) -> Result<i64, Box<dyn std::error::Error>> {
    let created = create(router, path, data)
        .await?
        .map_err(|(status, body)| format!("{path}: {status} {body}"))?;
    let seconds =
        (date_of(&created, "retentionDate")? - date_of(&created, "createdAt")?).num_seconds();
    assert_eq!(seconds % DAY_SECONDS, 0, "{path}: {seconds}");
    Ok(seconds / DAY_SECONDS)
}

/// `more` of a row of `entity`.
fn of(entity: &str, mut more: Value) -> Value {
    more["primaryEntityId"] = json!(entity);
    more["primaryEntityType"] = json!("OpenTelemetry");
    more
}

#[tokio::test]
async fn a_telemetry_row_is_kept_as_long_as_its_resource_keeps_its_kind() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    seed_kinds(&pool).await?;
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = routes(&mock, Some(&pool))?;

    // A log by its severity, else its service's days.
    let log = |severity: &str| {
        of(
            PAYMENTS,
            json!({ "severityText": severity, "body": "a line" }),
        )
    };
    assert_eq!(kept_days(&router, "/logs", log("Error")).await?, 10);
    assert_eq!(kept_days(&router, "/logs", log("Debug")).await?, 30);
    // A span and an exception by the span's status code, as the retention form keys it.
    let span = |code: i64| of(PAYMENTS, json!({ "statusCode": code, "name": "GET /" }));
    assert_eq!(kept_days(&router, "/span", span(2)).await?, 12);
    assert_eq!(kept_days(&router, "/span", span(1)).await?, 30);
    let exception = of(PAYMENTS, json!({ "spanStatusCode": 2, "message": "boom" }));
    assert_eq!(kept_days(&router, "/exceptions", exception).await?, 12);
    // A metric, a profile, a profile sample and a security event by their kind.
    let metric = of(PAYMENTS, json!({ "name": "cpu", "value": 1.0 }));
    assert_eq!(kept_days(&router, "/metrics", metric).await?, 30);
    for path in ["/profile", "/profile-sample"] {
        assert_eq!(
            kept_days(&router, path, of(PAYMENTS, json!({}))).await?,
            3,
            "{path}"
        );
    }
    let event = of(PAYMENTS, json!({ "message": "Sign-in" }));
    assert_eq!(kept_days(&router, "/security-events", event).await?, 4);
    // Another project's service is no resource of this one: the project's 20 days.
    let theirs = of(THEIRS, json!({ "severityText": "Error", "body": "a line" }));
    assert_eq!(kept_days(&router, "/logs", theirs).await?, 20);
    // A retentionDate sent as null is none sent: the server sets it.
    let mut unset = log("Error");
    unset["retentionDate"] = Value::Null;
    assert_eq!(kept_days(&router, "/logs", unset).await?, 10);
    // A row whose resource has no name cannot be given one, and must send it.
    let mut nameless = log("Error");
    nameless["primaryEntityId"] = json!("");
    let refused = create(&router, "/logs", nameless)
        .await?
        .err()
        .ok_or("a log of no resource was created")?;
    assert_eq!(refused.0, StatusCode::BAD_REQUEST, "{}", refused.1);
    assert!(
        refused.1.contains("retentionDate is required"),
        "{}",
        refused.1
    );
    Ok(())
}

#[tokio::test]
async fn a_cost_allocation_keeps_its_clusters_retention_from_its_windows_start() -> TestResult {
    keep_fixed_times();
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    seed_kinds(&pool).await?;
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = routes(&mock, Some(&pool))?;
    let window_start = DateTime::parse_from_rfc3339("2026-12-10T00:00:00Z")?.with_timezone(&Utc);
    let allocation = |cluster: &str| {
        json!({
            "kubernetesClusterId": cluster,
            "windowStart": "2026-12-10 00:00:00.000",
            "windowEnd": "2026-12-11 00:00:00.000",
            "namespace": "payments",
        })
    };
    for (cluster, days) in [(CLUSTER, 9), ("not-a-cluster", 20)] {
        let created = create(&router, "/kubernetes-cost-allocation", allocation(cluster))
            .await?
            .map_err(|(status, body)| format!("{status} {body}"))?;
        let kept = (date_of(&created, "retentionDate")? - window_start).num_seconds();
        assert_eq!(kept, days * DAY_SECONDS, "{cluster}");
    }
    Ok(())
}

#[tokio::test]
async fn a_monitor_log_keeps_the_installations_monitor_log_retention() -> TestResult {
    keep_fixed_times();
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = routes(&mock, Some(&pool))?;
    let log =
        || json!({ "monitorId": Uuid::new_v4().to_string(), "time": "2026-12-16 10:00:00.000" });
    for (setting, days) in [(Some(3), 3), (Some(0), 1), (None, 1)] {
        sqlx::query(r#"UPDATE "GlobalConfig" SET "monitorLogRetentionInDays" = $1 WHERE _id = $2"#)
            .bind(setting)
            .bind(Uuid::nil())
            .execute(&pool)
            .await?;
        assert_eq!(
            kept_days(&router, "/monitor-log", log()).await?,
            days,
            "{setting:?}"
        );
    }
    Ok(())
}

#[derive(Debug)]
struct Lapsed;

impl ou_db_pg::enterprise_features::EnterpriseFeatures for Lapsed {
    fn is_feature_active(&self, _feature: &str) -> bool {
        false
    }
}

#[tokio::test]
async fn without_telemetry_retention_a_created_row_keeps_its_projects_default() -> TestResult {
    keep_fixed_times();
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    seed_kinds(&pool).await?;
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = routes(&mock, Some(&pool))?;
    ou_telemetry::retention_edition::install(Some(Arc::new(Lapsed)));
    let log = of(
        PAYMENTS,
        json!({ "severityText": "Error", "body": "a line" }),
    );
    assert_eq!(kept_days(&router, "/logs", log).await?, 20);
    let created = create(
        &router,
        "/kubernetes-cost-allocation",
        json!({
            "kubernetesClusterId": CLUSTER,
            "windowStart": "2026-12-10 00:00:00.000",
            "windowEnd": "2026-12-11 00:00:00.000",
            "namespace": "payments",
        }),
    )
    .await?
    .map_err(|(status, body)| format!("{status} {body}"))?;
    let window_start = DateTime::parse_from_rfc3339("2026-12-10T00:00:00Z")?.with_timezone(&Utc);
    assert_eq!(
        (date_of(&created, "retentionDate")? - window_start).num_seconds(),
        20 * DAY_SECONDS
    );
    // A change event too: its project's default, neither its service's own nor the project's
    // metrics retention (`applyRetentionOverrideEdition` clears the project's per-type config).
    assert_eq!(
        kept_seconds(&router, Some((CHECKOUT, "OpenTelemetry"))).await?,
        20 * DAY_SECONDS
    );
    Ok(())
}
