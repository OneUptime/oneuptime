//! A change event made through `POST /api/change-events` is kept as long as Node's
//! `ChangeEventService` kept it (#14465): one naming no resource a year, one of a resource as long
//! as that resource keeps its metrics - its own setting, else its project's, held to the project's
//! maximum - where every other row the route makes is kept 15 days.

mod common;

use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Utc};
use common::{owner_headers, send_json, HeaderCallers, MockClickHouse, TEST_TENANT_ID};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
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
