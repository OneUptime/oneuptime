//! Unit and live-datastore integration tests for #14033:
//! 1. Master-password hash verification + automatic rehash/upgrade on use for BOTH
//!    Status Pages and Dashboards (under rotated `ENCRYPTION_SECRET_PREVIOUS` and
//!    legacy SHA-256 v2 hashes) on live PostgreSQL;
//! 2. What an SLO reads from ClickHouse: its `release-check` the requests themselves, its
//!    `monthly-report` the steps kept in `SloHistory` (`good.count` / `total.count` with
//!    `ReplacingMergeTree` version deduplication);
//! 3. Production `LiveDataSourceExecutor` wired into `PlatformDomainState::for_server`:
//!    - Built-in project metrics PromQL (`"oneuptime-metrics"` and dashboard stored
//!      PromQL widgets) executing against live ClickHouse `MetricItemV3` with
//!      `serviceIds` and `seriesLabels` narrowing;
//!    - External connectors (Prometheus, Loki, Elasticsearch, REST API, ClickHouse,
//!      PostgreSQL) + `SqlQueryGuard` + SSRF `EgressGuard` enforcement.
use crate::common;
use crate::common::{send, send_json, user_headers, TestResult};
use axum::extract::Query;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{Duration, Utc};
use ou_config::EnvSource;
use ou_db_ch::testing::{client_for, TEST_CLUSTER};
use ou_db_ch::{apply_clickhouse_baseline, ClickHouseBaseline, ClickHouseClient, ClusterTarget};
use ou_domain_platform::live_data_source::{validate_read_only_sql, LiveDataSourceExecutor};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::slo_evaluator::event_accumulation_fingerprint;
use ou_domain_platform::state::*;
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use ou_security::InMemoryRateLimitStore;
use ou_testkit::TestClickHouseDatabase;
use serde_json::json;
use sqlx::Row;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

async fn seed_project(pool: &sqlx::PgPool, project_id: Uuid) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Acme', $2, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("acme-{}", project_id.simple()))
    .execute(pool)
    .await?;
    Ok(())
}

/// Reserves an isolated ClickHouse database on `OU_TEST_CLICKHOUSE_URL`.
/// Applies the full clustered baseline when cluster `oneuptime` is configured
/// (CI / production ClickHouse), or falls back to standalone `SloHistory` and
/// `MetricItemV3` tables with identical columns on single-node ClickHouse.
async fn fresh_test_clickhouse() -> TestResult<Option<(TestClickHouseDatabase, ClickHouseClient)>> {
    let Some(db) = TestClickHouseDatabase::reserve()? else {
        return Ok(None);
    };
    let client = client_for(&db)?;
    let target = ClusterTarget::new(db.database(), TEST_CLUSTER, None)?;
    if apply_clickhouse_baseline(&client, ClickHouseBaseline::embedded()?, &target)
        .await
        .is_err()
    {
        client
            .execute_on_server(&format!(
                "CREATE DATABASE IF NOT EXISTS `{}`",
                db.database()
            ))
            .await?;
        client
            .execute(
                "CREATE TABLE IF NOT EXISTS SloHistory (
                    `projectId` String,
                    `sloId` String,
                    `metricName` LowCardinality(String),
                    `bucketStart` DateTime,
                    `value` Float64,
                    `version` UInt64,
                    `_id` String,
                    `createdAt` DateTime
                )
                ENGINE = ReplacingMergeTree(version)
                ORDER BY (projectId, sloId, metricName, bucketStart)",
            )
            .await?;
        client
            .execute(
                "CREATE TABLE IF NOT EXISTS MetricItemV3 (
                    `projectId` String,
                    `primaryEntityId` String,
                    `primaryEntityType` LowCardinality(Nullable(String)),
                    `name` String,
                    `metricPointType` LowCardinality(Nullable(String)),
                    `time` DateTime64(9),
                    `timeUnixNano` UInt64,
                    `attributes` Map(String, String),
                    `attributeKeys` Array(String) DEFAULT mapKeys(attributes),
                    `count` Nullable(Int64),
                    `sum` Nullable(Float64),
                    `value` Nullable(Float64),
                    `retentionDate` DateTime,
                    `_id` String,
                    `createdAt` DateTime
                )
                ENGINE = MergeTree
                ORDER BY (projectId, name, time)",
            )
            .await?;
    }
    Ok(Some((db, client)))
}

#[tokio::test]
async fn master_password_verifies_and_upgrades_hashes_for_status_pages_and_dashboards_on_live_postgres(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    seed_project(&pool, project_id).await?;

    let old_secret = "old-installation-secret-before-rotation";
    let new_secret = "new-installation-secret-after-rotation";

    let config = PlatformConfig {
        encryption_secret: new_secret.to_string(),
        previous_encryption_secret: Some(old_secret.to_string()),
        ..PlatformConfig::default()
    };

    let pg_store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let state = Arc::new(PlatformDomainState::with_components(
        config,
        Arc::clone(&pg_store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    ));
    let router = common::router(Arc::clone(&state));

    // ---------------------------------------------------------------------
    // 1. Status Page: rotated ENCRYPTION_SECRET_PREVIOUS -> upgrades in PG
    // ---------------------------------------------------------------------
    let sp_rotated = Uuid::new_v4();
    let old_salt = ou_crypto::generate_password_salt();
    let old_hash = ou_crypto::hash_password("sp-secret-1", &old_salt, old_secret)?;
    sqlx::query(
        r#"INSERT INTO "StatusPage" (
               "_id", "projectId", "name", "slug", "isPublicStatusPage",
               "isArchived", "enableMasterPassword", "masterPassword",
               "masterPasswordSalt", "version", "createdByActorType",
               "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Rotated SP', $3, false, false, true, $4, $5, 1, 'System', NOW(), NOW())"#,
    )
    .bind(sp_rotated)
    .bind(project_id)
    .bind(format!("sp-rot-{}", sp_rotated.simple()))
    .bind(&old_hash)
    .bind(&old_salt)
    .execute(&pool)
    .await?;

    // Wrong password rejected (400) and does NOT alter stored hash.
    let bad_sp = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/master-password/{sp_rotated}"),
        &[],
        &json!({ "password": "wrong-password" }),
    )
    .await?;
    assert_eq!(bad_sp.status, StatusCode::BAD_REQUEST);

    // Valid password under `previous_encryption_secret` succeeds & upgrades in PG.
    let ok_sp = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/master-password/{sp_rotated}"),
        &[],
        &json!({ "password": "sp-secret-1" }),
    )
    .await?;
    assert_eq!(ok_sp.status, StatusCode::OK);
    assert!(ok_sp.header("set-cookie").is_some());

    let row = sqlx::query(
        r#"SELECT "masterPassword", "masterPasswordSalt" FROM "StatusPage" WHERE "_id" = $1"#,
    )
    .bind(sp_rotated)
    .fetch_one(&pool)
    .await?;
    let upgraded_hash: String = row.try_get("masterPassword")?;
    let upgraded_salt: String = row.try_get("masterPasswordSalt")?;
    assert_ne!(upgraded_hash, old_hash);
    assert_ne!(upgraded_salt, old_salt);
    assert!(!ou_crypto::password_needs_upgrade(&upgraded_hash));
    assert!(ou_crypto::verify_password(
        "sp-secret-1",
        &upgraded_hash,
        Some(&upgraded_salt),
        new_secret,
    )?);
    assert!(!ou_crypto::verify_password(
        "sp-secret-1",
        &upgraded_hash,
        Some(&upgraded_salt),
        old_secret,
    )?);

    // ---------------------------------------------------------------------
    // 2. Status Page: legacy SHA-256 v2 hash -> upgrades to scrypt in PG
    // ---------------------------------------------------------------------
    let sp_legacy = Uuid::new_v4();
    let legacy_salt = "legacy-salt-value";
    let legacy_hash = ou_crypto::legacy_hash_v2("sp-legacy-pw", new_secret, legacy_salt);
    assert!(ou_crypto::password_needs_upgrade(&legacy_hash));
    sqlx::query(
        r#"INSERT INTO "StatusPage" (
               "_id", "projectId", "name", "slug", "isPublicStatusPage",
               "isArchived", "enableMasterPassword", "masterPassword",
               "masterPasswordSalt", "version", "createdByActorType",
               "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Legacy SP', $3, false, false, true, $4, $5, 1, 'System', NOW(), NOW())"#,
    )
    .bind(sp_legacy)
    .bind(project_id)
    .bind(format!("sp-leg-{}", sp_legacy.simple()))
    .bind(&legacy_hash)
    .bind(legacy_salt)
    .execute(&pool)
    .await?;

    let ok_sp_leg = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/master-password/{sp_legacy}"),
        &[],
        &json!({ "password": "sp-legacy-pw" }),
    )
    .await?;
    assert_eq!(ok_sp_leg.status, StatusCode::OK);

    let row = sqlx::query(
        r#"SELECT "masterPassword", "masterPasswordSalt" FROM "StatusPage" WHERE "_id" = $1"#,
    )
    .bind(sp_legacy)
    .fetch_one(&pool)
    .await?;
    let upgraded_leg_hash: String = row.try_get("masterPassword")?;
    let upgraded_leg_salt: String = row.try_get("masterPasswordSalt")?;
    assert!(!ou_crypto::password_needs_upgrade(&upgraded_leg_hash));
    assert!(ou_crypto::verify_password(
        "sp-legacy-pw",
        &upgraded_leg_hash,
        Some(&upgraded_leg_salt),
        new_secret,
    )?);

    // ---------------------------------------------------------------------
    // 3. Dashboard: rotated secret & legacy SHA-256 v2 -> verify + upgrade
    // ---------------------------------------------------------------------
    let dash_rot = Uuid::new_v4();
    let dash_old_salt = ou_crypto::generate_password_salt();
    let dash_old_hash = ou_crypto::hash_password("dash-secret-1", &dash_old_salt, old_secret)?;
    sqlx::query(
        r#"INSERT INTO "Dashboard" (
               "_id", "projectId", "name", "slug", "dashboardViewConfig",
               "isPublicDashboard", "isArchived", "enableMasterPassword",
               "masterPassword", "masterPasswordSalt", "version",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Rotated Dash', $3, '{}'::jsonb, true, false, true, $4, $5, 1, 'System', NOW(), NOW())"#,
    )
    .bind(dash_rot)
    .bind(project_id)
    .bind(format!("dash-rot-{}", dash_rot.simple()))
    .bind(&dash_old_hash)
    .bind(&dash_old_salt)
    .execute(&pool)
    .await?;

    // Raw hash string MUST NOT verify as a password (proves we don't do raw equality).
    let raw_hash_attempt = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/master-password/{dash_rot}"),
        &[],
        &json!({ "password": dash_old_hash }),
    )
    .await?;
    assert_eq!(raw_hash_attempt.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        raw_hash_attempt.json()?["message"],
        "Invalid master password. Please try again."
    );

    let ok_dash = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/master-password/{dash_rot}"),
        &[],
        &json!({ "password": "dash-secret-1" }),
    )
    .await?;
    assert_eq!(ok_dash.status, StatusCode::OK);
    assert_eq!(ok_dash.json()?["authenticated"], true);

    let row = sqlx::query(
        r#"SELECT "masterPassword", "masterPasswordSalt" FROM "Dashboard" WHERE "_id" = $1"#,
    )
    .bind(dash_rot)
    .fetch_one(&pool)
    .await?;
    let dash_new_hash: String = row.try_get("masterPassword")?;
    let dash_new_salt: String = row.try_get("masterPasswordSalt")?;
    assert_ne!(dash_new_hash, dash_old_hash);
    assert_ne!(dash_new_salt, dash_old_salt);
    assert!(!ou_crypto::password_needs_upgrade(&dash_new_hash));
    assert!(ou_crypto::verify_password(
        "dash-secret-1",
        &dash_new_hash,
        Some(&dash_new_salt),
        new_secret,
    )?);

    // Dashboard legacy SHA-256 v2 -> upgrades to scrypt
    let dash_leg = Uuid::new_v4();
    let dash_leg_salt = "dash-legacy-salt";
    let dash_leg_hash = ou_crypto::legacy_hash_v2("dash-legacy-pw", new_secret, dash_leg_salt);
    sqlx::query(
        r#"INSERT INTO "Dashboard" (
               "_id", "projectId", "name", "slug", "dashboardViewConfig",
               "isPublicDashboard", "isArchived", "enableMasterPassword",
               "masterPassword", "masterPasswordSalt", "version",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Legacy Dash', $3, '{}'::jsonb, true, false, true, $4, $5, 1, 'System', NOW(), NOW())"#,
    )
    .bind(dash_leg)
    .bind(project_id)
    .bind(format!("dash-leg-{}", dash_leg.simple()))
    .bind(&dash_leg_hash)
    .bind(dash_leg_salt)
    .execute(&pool)
    .await?;

    let ok_dash_leg = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/master-password/{dash_leg}"),
        &[],
        &json!({ "password": "dash-legacy-pw" }),
    )
    .await?;
    assert_eq!(ok_dash_leg.status, StatusCode::OK);

    let row = sqlx::query(
        r#"SELECT "masterPassword", "masterPasswordSalt" FROM "Dashboard" WHERE "_id" = $1"#,
    )
    .bind(dash_leg)
    .fetch_one(&pool)
    .await?;
    let dash_upgraded_hash: String = row.try_get("masterPassword")?;
    let dash_upgraded_salt: String = row.try_get("masterPasswordSalt")?;
    assert!(!ou_crypto::password_needs_upgrade(&dash_upgraded_hash));
    assert!(ou_crypto::verify_password(
        "dash-legacy-pw",
        &dash_upgraded_hash,
        Some(&dash_upgraded_salt),
        new_secret,
    )?);

    Ok(())
}

#[tokio::test]
async fn a_release_check_and_a_monthly_report_read_an_slos_requests_from_clickhouse() -> TestResult
{
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch_client) = ou_testkit::or_skip!(fresh_test_clickhouse().await?);

    let project_id = Uuid::new_v4();
    let service_id = Uuid::new_v4();
    let slo_id = Uuid::new_v4();
    seed_project(&pool, project_id).await?;

    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Checkout Service', $3, 1, NOW(), NOW())"#,
    )
    .bind(service_id)
    .bind(project_id)
    .bind(format!("svc-{}", service_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjective" (
               "_id", "projectId", "name", "slug", "sliType", "targetPercentage",
               "windowType", "windowDays", "multiMonitorMode", "sloStatus",
               "atRiskThresholdPercentage", "deploymentsAllowed",
               "firstAccumulatedBucketStartAt", "lastAccumulatedBucketEndAt",
               "eventAccumulationFingerprint",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, $2, 'Checkout Success SLO', $3, 'Request Success', 99.0,
               'Rolling', 7, 'Any Down', 'Healthy', 25, true,
               NOW() - INTERVAL '1 hour', NOW(), $4, 1, 'System', NOW(), NOW()
           )"#,
    )
    .bind(slo_id)
    .bind(project_id)
    .bind(format!("slo-{}", slo_id.simple()))
    .bind(event_accumulation_fingerprint(
        "Request Success",
        &[service_id.to_string()],
        None,
        None,
        None,
    ))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveService" ("serviceLevelObjectiveId", "serviceId")
           VALUES ($1, $2)"#,
    )
    .bind(slo_id)
    .bind(service_id)
    .execute(&pool)
    .await?;

    let now = Utc::now();
    let b1 = (now - Duration::minutes(20))
        .format("%Y-%m-%d %H:%M:00")
        .to_string();
    let b2 = (now - Duration::minutes(10))
        .format("%Y-%m-%d %H:%M:00")
        .to_string();

    // Insert version 1 (stale bad counts) and version 2 (authoritative counts)
    // into ClickHouse SloHistory to verify `argMax(value, version)` deduplication.
    let insert_sql = format!(
        "INSERT INTO SloHistory (projectId, sloId, metricName, bucketStart, value, version, _id, createdAt) VALUES \
         ('{project_id}', '{slo_id}', 'good.count', '{b1}', 10, 1, '{}', now()), \
         ('{project_id}', '{slo_id}', 'total.count', '{b1}', 100, 1, '{}', now()), \
         ('{project_id}', '{slo_id}', 'good.count', '{b1}', 98, 2, '{}', now()), \
         ('{project_id}', '{slo_id}', 'total.count', '{b1}', 100, 2, '{}', now()), \
         ('{project_id}', '{slo_id}', 'good.count', '{b2}', 99, 1, '{}', now()), \
         ('{project_id}', '{slo_id}', 'total.count', '{b2}', 100, 1, '{}', now()), \
         ('{project_id}', '{slo_id}', 'sli.percent', '{b2}', 99.0, 1, '{}', now())",
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    ch_client.execute(&insert_sql).await?;

    // Insert live SpanItemV3 entry spans for two canary versions so release-check measures
    // live telemetry (`#16565`) rather than stale SloHistory!
    // v1.0: 10 good / 10 total (100% -> Pass)
    // v2.0: 7 good + 3 error / 10 total (70% -> Fail on 99% target)
    let span_ts = (now - Duration::minutes(2))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let mut span_rows = Vec::new();
    for i in 0..10_u32 {
        let trace_id = format!("{:032x}", i + 1);
        let span_id = format!("{:016x}", i + 1);
        span_rows.push(format!(
            "('{project_id}', '{service_id}', 'Service', '{trace_id}', '{span_id}', 'POST /checkout', \
              '{span_ts}', '{span_ts}', 1000000, 1, 1, map('resource.service.version', 'v1.0'), \
              now() + INTERVAL 15 DAY, '{}', now())",
            Uuid::new_v4(),
        ));
    }
    for i in 0..10_u32 {
        let trace_id = format!("{:032x}", i + 101);
        let span_id = format!("{:016x}", i + 101);
        let status_code = if i < 3 { 2 } else { 1 };
        span_rows.push(format!(
            "('{project_id}', '{service_id}', 'Service', '{trace_id}', '{span_id}', 'POST /checkout', \
              '{span_ts}', '{span_ts}', 1000000, {status_code}, 1, map('resource.service.version', 'v2.0'), \
              now() + INTERVAL 15 DAY, '{}', now())",
            Uuid::new_v4(),
        ));
    }
    let insert_spans_sql = format!(
        "INSERT INTO SpanItemV3 (projectId, primaryEntityId, primaryEntityType, traceId, spanId, name, \
         startTime, endTime, durationUnixNano, statusCode, isEntrySpan, attributes, retentionDate, _id, createdAt) VALUES {}",
        span_rows.join(", ")
    );
    ch_client.execute(&insert_spans_sql).await?;

    let config = PlatformConfig::default();
    let pg_store = Arc::new(PgPlatformStore::new(pool.clone(), &config).with_clickhouse(ch_client));
    // Mount HTTP router and verify release-check evaluates live SpanItemV3 counts (overall + canary).
    let state = Arc::new(PlatformDomainState::with_components(
        config,
        Arc::clone(&pg_store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    ));
    let router = common::router(state);
    let project_id_str = project_id.to_string();
    let auth = user_headers("slo-owner", &project_id_str);

    let rc_all = send_json(
        &router,
        Method::POST,
        &format!("/api/service-level-objective/{slo_id}/release-check"),
        &auth,
        &json!({
            "windowInMinutes": 60,
            "maxBurnRate": 20.0,
            "minimumRequestCount": 1
        }),
    )
    .await?;
    assert_eq!(rc_all.status, StatusCode::OK, "{:?}", rc_all.text());
    let rc_all_json = rc_all.json()?;
    assert_eq!(rc_all_json["goodRequestCount"], 17);
    assert_eq!(rc_all_json["totalRequestCount"], 20);
    let sli_all = rc_all_json["sliPercentage"]
        .as_f64()
        .ok_or("sliPercentage missing")?;
    assert!(
        (sli_all - 85.0).abs() < 0.01,
        "expected 85.0, got {sli_all}"
    );

    // Canary v1.0 passes (10/10 = 100%).
    let rc_v1 = send_json(
        &router,
        Method::POST,
        &format!("/api/service-level-objective/{slo_id}/release-check"),
        &auth,
        &json!({
            "windowInMinutes": 60,
            "serviceVersion": "v1.0",
            "maxBurnRate": 1.0,
            "failWithStatusCode": true
        }),
    )
    .await?;
    assert_eq!(rc_v1.status, StatusCode::OK);
    let rc_v1_json = rc_v1.json()?;
    assert_eq!(rc_v1_json["verdict"], "Pass");
    assert_eq!(rc_v1_json["goodRequestCount"], 10);
    assert_eq!(rc_v1_json["totalRequestCount"], 10);

    // Canary v2.0 fails (7/10 = 70%, burnRate = 30.0 > 1.0 -> HTTP 412).
    let rc_v2 = send_json(
        &router,
        Method::POST,
        &format!("/api/service-level-objective/{slo_id}/release-check"),
        &auth,
        &json!({
            "windowInMinutes": 60,
            "serviceVersion": "v2.0",
            "maxBurnRate": 1.0,
            "failWithStatusCode": true
        }),
    )
    .await?;
    assert_eq!(rc_v2.status, StatusCode::PRECONDITION_FAILED);
    let rc_v2_json = rc_v2.json()?;
    assert_eq!(rc_v2_json["verdict"], "Fail");
    assert_eq!(rc_v2_json["goodRequestCount"], 7);
    assert_eq!(rc_v2_json["totalRequestCount"], 10);

    // Monthly report sums SloHistory (197/200 = 98.5%) and matches Node sloMonthlyReportToJSON.
    // The two steps are minutes old: at the start of a month they are in the one before.
    let monthly = send(
        &router,
        Method::GET,
        &format!("/api/service-level-objective/{slo_id}/monthly-report?months=2"),
        &auth,
        None,
    )
    .await?;
    assert_eq!(monthly.status, StatusCode::OK);
    let mr_json = monthly.json()?;
    assert_eq!(mr_json["unit"], "Requests");
    assert_eq!(mr_json["sliType"], "Request Success");
    assert_eq!(mr_json["total"]["total"], 200.0);
    assert_eq!(mr_json["total"]["bad"], 3.0);
    assert_eq!(mr_json["total"]["verdict"], "BelowTarget");
    assert_eq!(mr_json["total"]["includesMonthToDate"], true);
    assert!(mr_json["months"][1]["monthStart"].as_str().is_some());
    assert!(mr_json["months"][1]["monthEnd"].as_str().is_some());
    assert_eq!(mr_json["months"][1]["isMonthToDate"], true);

    Ok(())
}

#[tokio::test]
async fn project_metrics_promql_runs_against_live_clickhouse_via_for_server() -> TestResult {
    let (ch_db, ch_client) = ou_testkit::or_skip!(fresh_test_clickhouse().await?);
    let project_id = Uuid::new_v4().to_string();
    let svc_a = Uuid::new_v4().to_string();
    let svc_b = Uuid::new_v4().to_string();

    let now = Utc::now();
    let t1 = now - Duration::minutes(10);
    let t2 = now - Duration::minutes(5);
    let t1_str = t1.format("%Y-%m-%d %H:%M:%S").to_string();
    let t2_str = t2.format("%Y-%m-%d %H:%M:%S").to_string();
    let t1_ns = i128::from(t1.timestamp_millis()) * 1_000_000;
    let t2_ns = i128::from(t2.timestamp_millis()) * 1_000_000;

    let insert_sql = format!(
        "INSERT INTO MetricItemV3 (projectId, primaryEntityId, primaryEntityType, name, metricPointType, time, timeUnixNano, attributes, value, retentionDate, _id, createdAt) VALUES \
         ('{project_id}', '{svc_a}', 'Service', 'http_requests_total', 'Sum', '{t1_str}', {t1_ns}, map('env', 'prod'), 42.0, now() + INTERVAL 15 DAY, '{}', now()), \
         ('{project_id}', '{svc_a}', 'Service', 'http_requests_total', 'Sum', '{t2_str}', {t2_ns}, map('env', 'prod'), 84.0, now() + INTERVAL 15 DAY, '{}', now()), \
         ('{project_id}', '{svc_a}', 'Service', 'http_requests_total', 'Sum', '{t2_str}', {t2_ns}, map('env', 'staging'), 999.0, now() + INTERVAL 15 DAY, '{}', now()), \
         ('{project_id}', '{svc_b}', 'Service', 'http_requests_total', 'Sum', '{t2_str}', {t2_ns}, map('env', 'prod'), 777.0, now() + INTERVAL 15 DAY, '{}', now())",
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    ch_client.execute(&insert_sql).await?;

    // Parse host & port from TestClickHouseDatabase URL so we wire through `PlatformConfig::for_server` + `EnvSource`.
    let parsed_ch = url::Url::parse(&ch_db.server().base_url)?;
    let ch_host = parsed_ch.host_str().unwrap_or("127.0.0.1");
    let ch_port = parsed_ch
        .port_or_known_default()
        .unwrap_or(8123)
        .to_string();
    let env = EnvSource::from_pairs([
        ("CLICKHOUSE_HOST", ch_host),
        ("CLICKHOUSE_PORT", ch_port.as_str()),
        ("CLICKHOUSE_DATABASE", ch_db.database()),
        ("CLICKHOUSE_USER", ch_db.server().username.as_str()),
        ("CLICKHOUSE_PASSWORD", ch_db.server().password.as_str()),
    ]);
    let mut warnings = Vec::new();
    let mut ch_cfg = ou_db_ch::ClickHouseConfig::new(ch_db.server().base_url.clone());
    ch_cfg.database = ch_db.database().to_string();
    ch_cfg.username = ch_db.server().username.clone();
    ch_cfg.password = ch_db.server().password.clone();
    let config = PlatformConfig::for_server(
        ServerSettings {
            host: "localhost".to_string(),
            http_protocol: "http".to_string(),
            encryption_secret: "test-secret".to_string(),
            token_signing_key: "test-signing".to_string(),
            issues_free_custom_domain_certificates: false,
        },
        &env,
        &mut warnings,
    )
    .with_clickhouse(ch_cfg);

    let store = Arc::new(InMemoryPlatformStore::new());
    let dash_id = Uuid::new_v4().to_string();
    store.seed_dashboard(DashboardRecord {
        id: dash_id.clone(),
        project_id: project_id.clone(),
        name: "Live PromQL Board".to_string(),
        description: "Backed by ClickHouse".to_string(),
        custom_domain: None,
        is_public: true,
        is_archived: false,
        master_password: None,
        stored_promql_queries: BTreeMap::from([(
            "w-prom".to_string(),
            "http_requests_total{env=\"prod\"}".to_string(),
        )]),
        view_config: json!({ "components": [] }),
        assets: BTreeMap::new(),
        ..DashboardRecord::default()
    });

    let state = Arc::new(PlatformDomainState::for_server(
        config,
        Arc::clone(&store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryRateLimitStore::new()),
        Arc::new(ou_cache::LocalCacheBackend::new(1024)),
        ou_db_pg::ModelEventEmitters::recording(),
        &env,
    ));
    let router = common::router(state);
    let auth = user_headers("prom-owner", &project_id);

    // 1. Authenticated `/api/data-source/query` with `"oneuptime-metrics"`,
    //    `serviceIds: [svc_a]`, and `seriesLabels: { "env": "prod" }`.
    let resp = send_json(
        &router,
        Method::POST,
        "/api/data-source/query",
        &auth,
        &json!({
            "dataSourceId": "oneuptime-metrics",
            "query": "http_requests_total",
            "resultKind": "TimeSeries",
            "startDate": (now - Duration::minutes(20)).to_rfc3339(),
            "endDate": now.to_rfc3339(),
            "stepInSeconds": 300,
            "serviceIds": [svc_a],
            "seriesLabels": { "env": "prod" }
        }),
    )
    .await?;
    assert_eq!(resp.status, StatusCode::OK, "{}", resp.text()?);
    let body = resp.json()?;
    assert_eq!(body["resultKind"], "TimeSeries");
    let points = body["result"]["data"]
        .as_array()
        .ok_or("expected array of TimeSeries points")?;
    assert!(
        !points.is_empty(),
        "expected non-empty PromQL points: {body}"
    );
    // Verify svc_b (777) and staging (999) were excluded by serviceIds + seriesLabels!
    for pt in points {
        assert_eq!(pt["attributes"]["env"], "prod");
        let val = pt["value"].as_f64().unwrap_or(-1.0);
        assert!(
            val != 999.0 && val != 777.0,
            "unfiltered series leaked: {pt}"
        );
    }

    // 2. Public `/api/dashboard/promql-query/{id}` executes stored PromQL against ClickHouse.
    let pub_resp = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/promql-query/{dash_id}"),
        &[],
        &json!({ "componentId": "w-prom", "queryIndex": 0 }),
    )
    .await?;
    assert_eq!(pub_resp.status, StatusCode::OK, "{}", pub_resp.text()?);
    let pub_body = pub_resp.json()?;
    assert_eq!(pub_body["resultKind"], "TimeSeries");
    let pub_points = pub_body["result"]["data"]
        .as_array()
        .ok_or("expected public promql points")?;
    assert!(!pub_points.is_empty(), "{pub_body}");

    Ok(())
}

async fn start_mock_connectors_server() -> TestResult<String> {
    let app = Router::new()
        // Prometheus
        .route(
            "/prom/api/v1/query",
            get(|headers: HeaderMap, Query(q): Query<HashMap<String, String>>| async move {
                if headers.get("authorization").and_then(|v| v.to_str().ok())
                    != Some("Bearer prom-token")
                {
                    return (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({ "status": "error", "error": "unauthorized" })),
                    );
                }
                let query = q.get("query").cloned().unwrap_or_default();
                if query == "1" {
                    return (
                        StatusCode::OK,
                        Json(json!({ "status": "success", "data": { "resultType": "scalar", "result": [1709251200, "1"] } })),
                    );
                }
                (
                    StatusCode::OK,
                    Json(json!({
                        "status": "success",
                        "data": {
                            "resultType": "vector",
                            "result": [{
                                "metric": { "__name__": "up", "job": "api" },
                                "value": [1709251200, "1"]
                            }]
                        }
                    })),
                )
            }),
        )
        .route(
            "/prom/api/v1/query_range",
            get(|| async {
                Json(json!({
                    "status": "success",
                    "data": {
                        "resultType": "matrix",
                        "result": [{
                            "metric": { "__name__": "cpu_usage", "host": "web-1" },
                            "values": [
                                [1709251200, "0.45"],
                                [1709251260, "0.52"]
                            ]
                        }]
                    }
                }))
            }),
        )
        // Loki
        .route(
            "/loki/loki/api/v1/labels",
            get(|| async { Json(json!({ "status": "success", "data": ["app"] })) }),
        )
        .route(
            "/loki/loki/api/v1/query_range",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                let is_metric = q
                    .get("query")
                    .is_some_and(|expr| expr.contains("count_over_time"));
                if is_metric {
                    Json(json!({
                        "status": "success",
                        "data": {
                            "resultType": "matrix",
                            "result": [{
                                "metric": { "app": "checkout" },
                                "values": [[1709251200, "7"]]
                            }]
                        }
                    }))
                } else {
                    Json(json!({
                        "status": "success",
                        "data": {
                            "resultType": "streams",
                            "result": [{
                                "stream": { "app": "checkout" },
                                "values": [["1709251200000000000", "order failed"]]
                            }]
                        }
                    }))
                }
            }),
        )
        // Elasticsearch
        .route(
            "/es/",
            get(|| async { Json(json!({ "cluster_name": "test-es" })) }),
        )
        .route(
            "/es/logs-*/_search",
            post(|| async {
                Json(json!({
                    "hits": {
                        "hits": [
                            { "_source": { "@timestamp": "2026-03-01T00:00:00Z", "level": "error", "msg": "boom" } }
                        ]
                    },
                    "aggregations": {
                        "by_service": {
                            "buckets": [{
                                "key": "api",
                                "over_time": {
                                    "buckets": [{
                                        "key_as_string": "2026-03-01T00:00:00Z",
                                        "key": 1772323200000i64,
                                        "doc_count": 12
                                    }]
                                }
                            }]
                        }
                    }
                }))
            }),
        )
        // REST API
        .route("/rest", get(|| async { Json(json!({ "ok": true })) }))
        .route(
            "/rest/metrics",
            get(|| async {
                Json(json!({
                    "data": {
                        "items": [
                            { "ts": "2026-03-01T00:00:00Z", "count": 15, "region": "us-east" },
                            { "ts": "2026-03-01T00:05:00Z", "count": 21, "region": "us-east" }
                        ]
                    }
                }))
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(format!("http://127.0.0.1:{}", addr.port()))
}

#[tokio::test]
async fn external_connectors_sql_guard_and_egress_guard_end_to_end() -> TestResult {
    let base_url = start_mock_connectors_server().await?;
    let now = Utc::now();
    let start = now - Duration::hours(1);

    // 1. Default SSRF egress guard blocks loopback, link-local metadata, and private IPs when configured.
    let strict_env = EnvSource::from_pairs([("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "true")]);
    let strict_exec =
        LiveDataSourceExecutor::from_config_and_env(&PlatformConfig::default(), &strict_env);
    for blocked_url in [
        format!("{base_url}/prom"),
        "http://169.254.169.254/latest/meta-data".to_string(),
        "http://10.0.0.1:9090".to_string(),
    ] {
        let ds = DataSourceRecord {
            id: Uuid::new_v4().to_string(),
            project_id: Uuid::new_v4().to_string(),
            name: "Blocked".to_string(),
            data_source_type: "Prometheus".to_string(),
            endpoint: blocked_url.clone(),
            ..DataSourceRecord::default()
        };
        let err = strict_exec
            .test_connection(&ds)
            .await
            .err()
            .unwrap_or_default();
        assert!(
            err.contains("egress guard"),
            "expected egress guard block for {blocked_url}, got: {err}"
        );
    }

    // 2. With loopback explicitly allowlisted in test SSRF policy, exercise all HTTP connectors.
    let loopback_entry =
        AllowlistEntry::parse("127.0.0.1").ok_or("failed to parse 127.0.0.1 allowlist entry")?;
    let test_policy = SsrfPolicy {
        allow_private_networks: true,
        allowlist: vec![loopback_entry],
        ..SsrfPolicy::default()
    };
    let exec = LiveDataSourceExecutor::new(None, test_policy);

    // -- Prometheus --
    let prom_ds = DataSourceRecord {
        id: Uuid::new_v4().to_string(),
        project_id: Uuid::new_v4().to_string(),
        name: "Prom".to_string(),
        data_source_type: "Prometheus".to_string(),
        endpoint: format!("{base_url}/prom"),
        api_token: Some("prom-token".to_string()),
        ..DataSourceRecord::default()
    };
    exec.test_connection(&prom_ds).await?;
    let prom_ts = exec
        .execute_query(DataSourceQueryRequest {
            project_id: &prom_ds.project_id,
            source: Some(&prom_ds),
            query: "cpu_usage",
            result_kind: "TimeSeries",
            start_date: start,
            end_date: now,
            step_in_seconds: Some(60),
            service_ids: None,
            excluded_service_ids: None,
            series_labels: None,
        })
        .await?;
    assert_eq!(prom_ts.result_kind, "TimeSeries");
    assert_eq!(prom_ts.result["data"].as_array().map(<[_]>::len), Some(2));
    assert_eq!(prom_ts.result["truncated"], json!(false));

    let prom_tbl = exec
        .execute_query(DataSourceQueryRequest {
            project_id: &prom_ds.project_id,
            source: Some(&prom_ds),
            query: "up",
            result_kind: "Table",
            start_date: start,
            end_date: now,
            step_in_seconds: None,
            service_ids: None,
            excluded_service_ids: None,
            series_labels: None,
        })
        .await?;
    assert_eq!(prom_tbl.result_kind, "Table");
    assert_eq!(prom_tbl.result["rows"].as_array().map(<[_]>::len), Some(1));

    // -- Loki --
    let loki_ds = DataSourceRecord {
        id: Uuid::new_v4().to_string(),
        project_id: Uuid::new_v4().to_string(),
        name: "Loki".to_string(),
        data_source_type: "Loki".to_string(),
        endpoint: format!("{base_url}/loki"),
        ..DataSourceRecord::default()
    };
    exec.test_connection(&loki_ds).await?;
    let loki_ts = exec
        .execute_query(DataSourceQueryRequest {
            project_id: &loki_ds.project_id,
            source: Some(&loki_ds),
            query: "count_over_time({app=\"checkout\"}[5m])",
            result_kind: "TimeSeries",
            start_date: start,
            end_date: now,
            step_in_seconds: Some(60),
            service_ids: None,
            excluded_service_ids: None,
            series_labels: None,
        })
        .await?;
    assert_eq!(loki_ts.result["data"].as_array().map(<[_]>::len), Some(1));
    let loki_tbl = exec
        .execute_query(DataSourceQueryRequest {
            project_id: &loki_ds.project_id,
            source: Some(&loki_ds),
            query: "{app=\"checkout\"}",
            result_kind: "Table",
            start_date: start,
            end_date: now,
            step_in_seconds: None,
            service_ids: None,
            excluded_service_ids: None,
            series_labels: None,
        })
        .await?;
    assert_eq!(loki_tbl.result["rows"][0]["line"], "order failed");

    // -- Elasticsearch --
    let es_ds = DataSourceRecord {
        id: Uuid::new_v4().to_string(),
        project_id: Uuid::new_v4().to_string(),
        name: "ES".to_string(),
        data_source_type: "Elasticsearch".to_string(),
        endpoint: format!("{base_url}/es"),
        additional_options: Some(json!({ "elasticsearchIndex": "logs-*" })),
        ..DataSourceRecord::default()
    };
    exec.test_connection(&es_ds).await?;
    let es_ts = exec
        .execute_query(DataSourceQueryRequest {
            project_id: &es_ds.project_id,
            source: Some(&es_ds),
            query: r#"{"query":{"range":{"@timestamp":{"gte":"$__startTime","lte":"$__endTime"}}}}"#,
            result_kind: "TimeSeries",
            start_date: start,
            end_date: now,
            step_in_seconds: None,
            service_ids: None,
            excluded_service_ids: None,
            series_labels: None,
        })
        .await?;
    assert_eq!(es_ts.result["data"][0]["value"], json!(12));
    assert_eq!(es_ts.result["data"][0]["attributes"]["by_service"], "api");
    let es_tbl = exec
        .execute_query(DataSourceQueryRequest {
            project_id: &es_ds.project_id,
            source: Some(&es_ds),
            query: r#"{"query":{"match_all":{}}}"#,
            result_kind: "Table",
            start_date: start,
            end_date: now,
            step_in_seconds: None,
            service_ids: None,
            excluded_service_ids: None,
            series_labels: None,
        })
        .await?;
    assert_eq!(es_tbl.result["rows"][0]["msg"], "boom");

    // -- REST API --
    let rest_ds = DataSourceRecord {
        id: Uuid::new_v4().to_string(),
        project_id: Uuid::new_v4().to_string(),
        name: "REST".to_string(),
        data_source_type: "REST API".to_string(),
        endpoint: format!("{base_url}/rest"),
        ..DataSourceRecord::default()
    };
    exec.test_connection(&rest_ds).await?;
    let rest_ts = exec
        .execute_query(DataSourceQueryRequest {
            project_id: &rest_ds.project_id,
            source: Some(&rest_ds),
            query: r#"{"path":"/metrics","rowsPath":"data.items","timestampField":"ts","valueField":"count","seriesField":"region"}"#,
            result_kind: "TimeSeries",
            start_date: start,
            end_date: now,
            step_in_seconds: None,
            service_ids: None,
            excluded_service_ids: None,
            series_labels: None,
        })
        .await?;
    assert_eq!(rest_ts.result["data"].as_array().map(<[_]>::len), Some(2));
    assert_eq!(rest_ts.result["data"][1]["value"], json!(21));
    assert_eq!(rest_ts.result["data"][1]["attributes"]["series"], "us-east");

    // Absolute URL in REST path is refused (SSRF protection).
    let abs_err = exec
        .execute_query(DataSourceQueryRequest {
            project_id: &rest_ds.project_id,
            source: Some(&rest_ds),
            query: r#"{"path":"http://169.254.169.254/latest"}"#,
            result_kind: "Table",
            start_date: start,
            end_date: now,
            step_in_seconds: None,
            service_ids: None,
            excluded_service_ids: None,
            series_labels: None,
        })
        .await;
    assert!(abs_err.is_err());

    // 3. Live PostgreSQL DataSource (stored encrypted in PG "DataSource", decrypted by PgPlatformStore).
    if let Some((pg_db, pool)) = ou_db_pg::testing::fresh_pool().await? {
        let project_id = Uuid::new_v4();
        let ds_id = Uuid::new_v4();
        seed_project(&pool, project_id).await?;
        let config = PlatformConfig::default();
        let pg_url = url::Url::parse(pg_db.url())?;
        let pg_host = pg_url.host_str().unwrap_or("127.0.0.1");
        let pg_port = i32::from(pg_url.port().unwrap_or(5432));
        let pg_db_name = pg_url.path().trim_start_matches('/');
        let pg_user = pg_url.username();
        let pg_pass = pg_url.password().unwrap_or("");
        let encrypted_pass = ou_crypto::encrypt(pg_pass, &config.encryption_secret);

        sqlx::query(
            r#"INSERT INTO "DataSource" (
                   "_id", "projectId", "name", "slug", "dataSourceType",
                   "databaseHost", "databasePort", "databaseName", "username", "password",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, 'Live PG', $3, 'PostgreSQL', $4, $5, $6, $7, $8, 1, 'System', NOW(), NOW())"#,
        )
        .bind(ds_id)
        .bind(project_id)
        .bind(format!("pg-{}", ds_id.simple()))
        .bind(pg_host)
        .bind(pg_port)
        .bind(pg_db_name)
        .bind(pg_user)
        .bind(encrypted_pass)
        .execute(&pool)
        .await?;

        let store = PgPlatformStore::new(pool.clone(), &config);
        let loaded = store
            .get_data_source(&project_id.to_string(), &ds_id.to_string())
            .await?
            .ok_or("loaded pg data source")?;
        assert_eq!(loaded.password.as_deref(), Some(pg_pass));

        exec.test_connection(&loaded).await?;
        let pg_tbl = exec
            .execute_query(DataSourceQueryRequest {
                project_id: &loaded.project_id,
                source: Some(&loaded),
                query: "SELECT 42 AS answer, $__rangeSeconds AS range_s",
                result_kind: "Table",
                start_date: start,
                end_date: now,
                step_in_seconds: None,
                service_ids: None,
                excluded_service_ids: None,
                series_labels: None,
            })
            .await?;
        assert_eq!(pg_tbl.result["rows"][0]["answer"], json!(42));
        assert_eq!(pg_tbl.result["rows"][0]["range_s"], json!(3600));

        // Read-only SQL guard refuses destructive SQL before reaching PostgreSQL.
        let write_err = exec
            .execute_query(DataSourceQueryRequest {
                project_id: &loaded.project_id,
                source: Some(&loaded),
                query: "DELETE FROM \"Project\"",
                result_kind: "Table",
                start_date: start,
                end_date: now,
                step_in_seconds: None,
                service_ids: None,
                excluded_service_ids: None,
                series_labels: None,
            })
            .await;
        assert!(write_err.is_err());
    }

    // 4. Live external ClickHouse DataSource.
    if let Some((ch_db, _ch_client)) = fresh_test_clickhouse().await? {
        let ch_url = url::Url::parse(&ch_db.server().base_url)?;
        let ch_ds = DataSourceRecord {
            id: Uuid::new_v4().to_string(),
            project_id: Uuid::new_v4().to_string(),
            name: "External CH".to_string(),
            data_source_type: "ClickHouse".to_string(),
            endpoint: String::new(),
            database_host: Some(ch_url.host_str().unwrap_or("127.0.0.1").to_string()),
            database_port: Some(ch_url.port_or_known_default().unwrap_or(8123)),
            database_name: Some(ch_db.database().to_string()),
            username: Some(ch_db.server().username.clone()),
            password: Some(ch_db.server().password.clone()),
            ..DataSourceRecord::default()
        };
        exec.test_connection(&ch_ds).await?;
        let ch_tbl = exec
            .execute_query(DataSourceQueryRequest {
                project_id: &ch_ds.project_id,
                source: Some(&ch_ds),
                query: "SELECT 7 AS lucky",
                result_kind: "Table",
                start_date: start,
                end_date: now,
                step_in_seconds: None,
                service_ids: None,
                excluded_service_ids: None,
                series_labels: None,
            })
            .await?;
        assert_eq!(ch_tbl.result["rows"][0]["lucky"], json!(7));
        assert!(validate_read_only_sql("DROP TABLE SloHistory").is_err());
    }

    Ok(())
}

#[tokio::test]
async fn r2_t3_14_postgres_live_data_source_sanitizes_connect_health_and_query_errors() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pg_url =
        url::Url::parse(&std::env::var("OU_TEST_PG_URL").unwrap_or_else(|_| {
            "postgres://postgres:postgres@127.0.0.1:55433/postgres".to_string()
        }))?;
    let host = pg_url.host_str().unwrap_or("127.0.0.1").to_string();
    let port = pg_url.port().unwrap_or(5432);
    let db_name = pg_url.path().trim_start_matches('/').to_string();
    let good_user = pg_url.username().to_string();
    let good_pass = pg_url.password().unwrap_or("postgres").to_string();

    let host_entry =
        AllowlistEntry::parse(&host).ok_or("failed to parse PG host allowlist entry")?;
    let test_policy = SsrfPolicy {
        allow_private_networks: true,
        allowlist: vec![host_entry],
        ..SsrfPolicy::default()
    };
    let exec = LiveDataSourceExecutor::new(None, test_policy);
    let now = Utc::now();
    let start = now - Duration::hours(1);

    // 1. Connect error with bogus credentials redacts username, password, and database_host!
    let bad_user = "ou_secret_pg_user_r2";
    let bad_pass = "ou_secret_pg_pass_r2";
    let bad_source = DataSourceRecord {
        id: Uuid::new_v4().to_string(),
        project_id: Uuid::new_v4().to_string(),
        name: "Bad PG".to_string(),
        data_source_type: "PostgreSQL".to_string(),
        endpoint: String::new(),
        database_host: Some(host.clone()),
        database_port: Some(port),
        database_name: Some(db_name.clone()),
        username: Some(bad_user.to_string()),
        password: Some(bad_pass.to_string()),
        ..DataSourceRecord::default()
    };
    let conn_err = exec
        .test_connection(&bad_source)
        .await
        .err()
        .ok_or("expected bad PG connect to fail")?;
    assert!(
        !conn_err.contains(bad_user) && !conn_err.contains(bad_pass) && !conn_err.contains(&host),
        "PostgreSQL connect error leaked secret: {conn_err}"
    );
    assert!(
        conn_err.contains("[REDACTED]"),
        "expected [REDACTED] in sanitized connect error: {conn_err}"
    );

    // 2. Wrapped SELECT query error and unwrapped SHOW query error BOTH sanitize secrets!
    let secret_token = "pg_token_must_redact_r2";
    let valid_source = DataSourceRecord {
        id: Uuid::new_v4().to_string(),
        project_id: Uuid::new_v4().to_string(),
        name: "Live PG".to_string(),
        data_source_type: "PostgreSQL".to_string(),
        endpoint: String::new(),
        database_host: Some(host.clone()),
        database_port: Some(port),
        database_name: Some(db_name),
        username: Some(good_user.clone()),
        password: Some(good_pass.clone()),
        api_token: Some(secret_token.to_string()),
        ..DataSourceRecord::default()
    };

    let select_err = exec
        .execute_query(DataSourceQueryRequest {
            project_id: &valid_source.project_id,
            source: Some(&valid_source),
            query: &format!(r#"SELECT * FROM "missing_{secret_token}_{good_pass}""#),
            result_kind: "Table",
            start_date: start,
            end_date: now,
            step_in_seconds: None,
            service_ids: None,
            excluded_service_ids: None,
            series_labels: None,
        })
        .await
        .err()
        .ok_or("expected missing table SELECT to fail")?;
    assert!(
        !select_err.contains(secret_token) && !select_err.contains(&good_pass),
        "PostgreSQL SELECT error leaked secret: {select_err}"
    );
    assert!(
        select_err.contains("[REDACTED]"),
        "expected [REDACTED] in SELECT error: {select_err}"
    );

    let show_err = exec
        .execute_query(DataSourceQueryRequest {
            project_id: &valid_source.project_id,
            source: Some(&valid_source),
            query: &format!(r#"SHOW "missing_{secret_token}_{good_pass}""#),
            result_kind: "Table",
            start_date: start,
            end_date: now,
            step_in_seconds: None,
            service_ids: None,
            excluded_service_ids: None,
            series_labels: None,
        })
        .await
        .err()
        .ok_or("expected invalid SHOW to fail")?;
    assert!(
        !show_err.contains(secret_token) && !show_err.contains(&good_pass),
        "PostgreSQL SHOW error leaked secret: {show_err}"
    );
    assert!(
        show_err.contains("[REDACTED]"),
        "expected [REDACTED] in SHOW error: {show_err}"
    );

    pool.close().await;
    Ok(())
}
