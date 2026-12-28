//! Telemetry Data Scanner jobs (`DataSecurity:ScanTelemetry`, `DataSecurity:ScanProjectTelemetry`)
//! and all five `DataStoreFinding` telemetry action routes (`occurrences`, `scrub-impact`,
//! `scrub`, `drop-metric-impact`, `drop-metric`) against real local PostgreSQL and ClickHouse.
use crate::common;
use crate::common::{member_headers, member_with_grants, send_json, HttpResponse, TestResult};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_ch::statement::{format_clickhouse_datetime, format_clickhouse_datetime64};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::trial_features::NothingHeldBack;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::data_security::executor::{DataSecurityExecutor, SCAN_TELEMETRY_JOB};
use ou_domain_platform::data_security::jobs::SCAN_PROJECT_TELEMETRY_JOB;
use ou_domain_platform::data_security::kinds::{kind, telemetry_store_key};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, PlatformStore,
};
use ou_jobs::PgJobQueue;
use ou_testkit::TestClickHouseDatabase;
use ou_workers::catalog::{find_job_spec, DomainJobExecutor};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

fn clickhouse_config_of(db: &TestClickHouseDatabase) -> ClickHouseConfig {
    let mut ch = ClickHouseConfig::new(db.server().base_url.clone());
    ch.database = db.database().to_string();
    ch.username = db.server().username.clone();
    ch.password = db.server().password.clone();
    ch
}

async fn build_service_and_deps(
    pool: &PgPool,
    ch: ClickHouseClient,
) -> TestResult<(Arc<PgService>, ExecutorDeps)> {
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: PlatformConfig::default().encryption_secret,
            ..PgServiceConfig::default()
        },
    ));
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(LocalCacheBackend::new(1_000)),
    )
    .with_clickhouse(ch)
    .with_env(Arc::new(EnvSource::from_pairs([
        ("HOST", "app.example.com"),
        ("HTTP_PROTOCOL", "https"),
    ])));
    Ok((service, deps))
}

fn build_platform_router(
    pool: &PgPool,
    service: Arc<PgService>,
    ch_db: &TestClickHouseDatabase,
    ch: ClickHouseClient,
) -> Router {
    let config = PlatformConfig::default().with_clickhouse(clickhouse_config_of(ch_db));
    let store = PgPlatformStore::new(pool.clone(), &config).with_clickhouse(ch);
    let state = PlatformDomainState::with_components(
        config,
        Arc::new(store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    )
    .with_hooked_service(service)
    .with_trial_gate(Arc::new(NothingHeldBack));
    common::router(Arc::new(state))
}

async fn run_job(deps: &ExecutorDeps, name: &str, data: Value) -> TestResult<String> {
    let spec = find_job_spec(name, false).ok_or_else(|| format!("missing spec {name}"))?;
    let ctx = WorkerJobContext::new(
        name,
        QueueName::Worker,
        json!({ "jobName": name, "data": data }),
        JobDeadline::with_timeout(std::time::Duration::from_secs(60)),
    );
    Ok(DataSecurityExecutor::new(deps.clone())
        .execute(spec, &ctx)
        .await?
        .summary)
}

async fn take_queued_jobs(pool: &PgPool) -> TestResult<Vec<(String, Value)>> {
    let rows: Vec<Value> = sqlx::query_scalar(r#"DELETE FROM "ou_jobs" RETURNING "payload""#)
        .fetch_all(pool)
        .await?;
    Ok(rows
        .into_iter()
        .map(|payload| {
            let name = payload
                .get("jobName")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let data = payload.get("data").cloned().unwrap_or(Value::Null);
            (name, data)
        })
        .collect())
}

async fn store_ch_rows(ch: &ClickHouseClient, table: &str, rows: &[Value]) -> TestResult {
    let payload: Vec<String> = rows.iter().map(Value::to_string).collect();
    ch.insert_json_each_row_bytes(table, payload.join("\n").as_bytes())
        .await?;
    Ok(())
}

fn log_row(
    project: &str,
    service: &str,
    body: &str,
    attributes: Value,
    time: DateTime<Utc>,
) -> Value {
    json!({
        "projectId": project,
        "primaryEntityId": service,
        "primaryEntityType": "OpenTelemetry",
        "time": format_clickhouse_datetime64(time),
        "timeUnixNano": u64::try_from(time.timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0),
        "severityText": "INFO",
        "severityNumber": 9,
        "attributes": attributes,
        "body": body,
        "retentionDate": format_clickhouse_datetime(time + Duration::days(15)),
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_clickhouse_datetime(time),
    })
}

fn span_row(
    project: &str,
    service: &str,
    name: &str,
    attributes: Value,
    is_llm_span: bool,
    time: DateTime<Utc>,
) -> Value {
    json!({
        "projectId": project,
        "primaryEntityId": service,
        "primaryEntityType": "OpenTelemetry",
        "startTime": format_clickhouse_datetime64(time),
        "endTime": format_clickhouse_datetime64(time + Duration::milliseconds(20)),
        "startTimeUnixNano": u64::try_from(time.timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0),
        "endTimeUnixNano": u64::try_from((time + Duration::milliseconds(20)).timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0),
        "traceId": Uuid::new_v4().simple().to_string(),
        "spanId": Uuid::new_v4().simple().to_string()[..16].to_string(),
        "name": name,
        "kind": "SpanKindServer",
        "isLlmSpan": if is_llm_span { 1 } else { 0 },
        "attributes": attributes,
        "retentionDate": format_clickhouse_datetime(time + Duration::days(15)),
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_clickhouse_datetime(time),
    })
}

fn exception_row(project: &str, service: &str, message: &str, time: DateTime<Utc>) -> Value {
    json!({
        "projectId": project,
        "primaryEntityId": service,
        "primaryEntityType": "OpenTelemetry",
        "time": format_clickhouse_datetime64(time),
        "timeUnixNano": u64::try_from(time.timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0),
        "exceptionType": "ValidationError",
        "message": message,
        "stackTrace": "at handleRequest (src/api.ts:42)",
        "fingerprint": Uuid::new_v4().simple().to_string(),
        "attributes": {},
        "retentionDate": format_clickhouse_datetime(time + Duration::days(15)),
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_clickhouse_datetime(time),
    })
}

fn metric_row(
    project: &str,
    service: &str,
    name: &str,
    attributes: Value,
    time: DateTime<Utc>,
) -> Value {
    json!({
        "projectId": project,
        "primaryEntityId": service,
        "primaryEntityType": "OpenTelemetry",
        "name": name,
        "metricPointType": "Sum",
        "time": format_clickhouse_datetime64(time),
        "timeUnixNano": u64::try_from(time.timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0),
        "attributes": attributes,
        "value": 1.0,
        "retentionDate": format_clickhouse_datetime(time + Duration::days(15)),
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_clickhouse_datetime(time),
    })
}

fn rum_session_row(project: &str, rum_app_id: &str, tags: Value, time: DateTime<Utc>) -> Value {
    json!({
        "projectId": project,
        "rumApplicationId": rum_app_id,
        "primaryEntityId": rum_app_id,
        "primaryEntityType": "RumApplication",
        "startTime": format_clickhouse_datetime64(time),
        "endTime": format_clickhouse_datetime64(time + Duration::seconds(30)),
        "clientReportedStartTime": format_clickhouse_datetime64(time),
        "sessionId": Uuid::new_v4().to_string(),
        "version": 1,
        "isFinalized": true,
        "tags": tags,
        "attributes": {},
        "identifiedUserTraits": {},
        "retentionDate": format_clickhouse_datetime(time + Duration::days(15)),
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_clickhouse_datetime(time),
    })
}

async fn post_api(
    router: &Router,
    headers: &[(&str, &str)],
    path: &str,
    body: Value,
) -> TestResult<(StatusCode, Value)> {
    let resp: HttpResponse =
        send_json(router, Method::POST, &format!("/api{path}"), headers, &body).await?;
    Ok((resp.status, resp.json()?))
}

async fn insert_user(pool: &PgPool) -> TestResult<&'static str> {
    let user: &'static str = Box::leak(Uuid::new_v4().to_string().into_boxed_str());
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
           VALUES ($1, 1, $2, 'Ada', $3)"#,
    )
    .bind(Uuid::parse_str(user)?)
    .bind(format!("{user}@acme-corp.io"))
    .bind(user)
    .execute(pool)
    .await?;
    Ok(user)
}

#[tokio::test]
async fn scan_telemetry_queues_and_scans_all_clickhouse_signals_and_tracks_state() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let (_service, deps) = build_service_and_deps(&pool, ch.clone()).await?;

    let project_id = Uuid::new_v4();
    let payments_svc = Uuid::new_v4();
    let private_llm_svc = Uuid::new_v4();
    let retired_svc = Uuid::new_v4();
    let unseen_svc = Uuid::new_v4();
    let rum_app = Uuid::new_v4();
    let project_str = project_id.to_string();
    let payments_str = payments_svc.to_string();
    let private_llm_str = private_llm_svc.to_string();
    let retired_str = retired_svc.to_string();
    let unseen_str = unseen_svc.to_string();
    let rum_str = rum_app.to_string();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "isBlocked")
           VALUES ($1, 1, 'Acme Shop', 'acme-shop', false)"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    for (svc_id, name, slug) in [
        (payments_svc, "payments-api", "payments-api"),
        (private_llm_svc, "private-llm", "private-llm"),
        (retired_svc, "retired-worker", "retired-worker"),
        (unseen_svc, "unseen-worker", "unseen-worker"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "lastSeenAt")
               VALUES ($1, 1, $2, $3, $4, now())"#,
        )
        .bind(svc_id)
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .execute(&pool)
        .await?;
    }

    // Deleted within the hour the scan reads: their telemetry is still there.
    sqlx::query(r#"UPDATE "Service" SET "deletedAt" = now() WHERE "_id" IN ($1, $2)"#)
        .bind(retired_svc)
        .bind(unseen_svc)
        .execute(&pool)
        .await?;

    sqlx::query(
        r#"INSERT INTO "RumApplication" ("_id", "version", "projectId", "name", "slug", "appIdentifier", "lastSeenAt")
           VALUES ($1, 1, $2, 'web-app', 'web-app', 'web-app', now())"#,
    )
    .bind(rum_app)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Restricted company-tool AI service whose conversations must NOT be sampled.
    sqlx::query(
        r#"INSERT INTO "LlmObservabilityConnection" ("_id", "version", "projectId", "name", "provider", "secrets", "serviceId", "conversationReaders")
           VALUES ($1, 1, $2, 'Claude Enterprise', 'claude-enterprise', '{}', $3, 'OwnersAndAdmins')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(private_llm_svc)
    .execute(&pool)
    .await?;

    // Pre-existing Exceptions store with content scanning switched OFF: must be skipped! And the
    // Logs store of one of the deleted services, from before it was deleted.
    let disabled_exceptions_store = Uuid::new_v4();
    for (store, service, name, kind, is_scanned) in [
        (
            disabled_exceptions_store,
            payments_svc,
            "payments-api",
            "Exceptions",
            false,
        ),
        (Uuid::new_v4(), retired_svc, "retired-worker", "Logs", true),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider",
                   "serviceId", "sensitivity", "exposure", "isArchived", "isContentScanEnabled")
               VALUES ($1, 1, $2, $3, $4, $5, 'telemetry', $6, 'Internal', 'Internal', false, $7)"#,
        )
        .bind(store)
        .bind(project_id)
        .bind(format!("{name} ({kind})"))
        .bind(format!("telemetry:{service}:{kind}"))
        .bind(kind)
        .bind(service)
        .bind(is_scanned)
        .execute(&pool)
        .await?;
    }

    // Seed real ClickHouse rows across Logs, Traces, AI Conversations, Exceptions, Metrics, RUM Sessions.
    store_ch_rows(
        &ch,
        "LogItemV3Local",
        &[
            log_row(
                &project_str,
                &payments_str,
                "Checkout receipt sent to jane@acme-corp.io",
                json!({ "user.email": "sam@acme-corp.io", "http.method": "POST" }),
                now - Duration::minutes(10),
            ),
            log_row(
                &project_str,
                &payments_str,
                "Health check ok",
                json!({ "http.method": "GET" }),
                now - Duration::minutes(5),
            ),
            log_row(
                &project_str,
                &retired_str,
                "Queue drained, told ann@acme-corp.io",
                json!({}),
                now - Duration::minutes(4),
            ),
            log_row(
                &project_str,
                &unseen_str,
                "Queue filled, told ben@acme-corp.io",
                json!({}),
                now - Duration::minutes(4),
            ),
        ],
    )
    .await?;

    store_ch_rows(
        &ch,
        "SpanItemV3Local",
        &[
            span_row(
                &project_str,
                &payments_str,
                "POST /orders",
                json!({ "customer.email": "bob@acme-corp.io" }),
                false,
                now - Duration::minutes(9),
            ),
            span_row(
                &project_str,
                &payments_str,
                "chat gpt-4o",
                json!({
                    "gen_ai.system": "openai",
                    "gen_ai.input.messages": "Please email carol@acme-corp.io about order 42",
                }),
                true,
                now - Duration::minutes(8),
            ),
            // Restricted AI service conversation: must NOT be sampled!
            span_row(
                &project_str,
                &private_llm_str,
                "claude-code session",
                json!({
                    "gen_ai.system": "anthropic",
                    "gen_ai.input.messages": "Contact exec@acme-corp.io directly",
                }),
                true,
                now - Duration::minutes(7),
            ),
        ],
    )
    .await?;

    store_ch_rows(
        &ch,
        "ExceptionItemV3Local",
        &[exception_row(
            &project_str,
            &payments_str,
            "Failed to bill dave@acme-corp.io",
            now - Duration::minutes(6),
        )],
    )
    .await?;

    let mut metric_rows = vec![
        // Give both leaky metrics 3 points each so they are always among the busiest metrics.
        metric_row(
            &project_str,
            &payments_str,
            "http.server.requests",
            json!({ "customer.email": "eve@acme-corp.io" }),
            now - Duration::minutes(5),
        ),
        metric_row(
            &project_str,
            &payments_str,
            "http.server.requests",
            json!({ "customer.email": "eve@acme-corp.io" }),
            now - Duration::minutes(4),
        ),
        metric_row(
            &project_str,
            &payments_str,
            "http.server.requests",
            json!({ "customer.email": "eve@acme-corp.io" }),
            now - Duration::minutes(3),
        ),
        metric_row(
            &project_str,
            &payments_str,
            "req.frank@acme-corp.io.total",
            json!({ "env": "prod" }),
            now - Duration::minutes(5),
        ),
        metric_row(
            &project_str,
            &payments_str,
            "req.frank@acme-corp.io.total",
            json!({ "env": "prod" }),
            now - Duration::minutes(4),
        ),
        metric_row(
            &project_str,
            &payments_str,
            "req.frank@acme-corp.io.total",
            json!({ "env": "prod" }),
            now - Duration::minutes(3),
        ),
    ];
    // Add 105 extra distinct metrics (> 100 per-scan cap) so metric rotation ring persists a cursor.
    for i in 0..105 {
        metric_rows.push(metric_row(
            &project_str,
            &payments_str,
            &format!("service.worker.queue_{i:03}.depth"),
            json!({ "env": "prod" }),
            now - Duration::minutes(4),
        ));
    }
    store_ch_rows(&ch, "MetricItemV3Local", &metric_rows).await?;

    store_ch_rows(
        &ch,
        "RumSessionV1Local",
        &[rum_session_row(
            &project_str,
            &rum_str,
            json!({ "customer_email": "grace@acme-corp.io" }),
            now - Duration::minutes(3),
        )],
    )
    .await?;

    // 1. DataSecurity:ScanTelemetry enqueues DataSecurity:ScanProjectTelemetry for our project.
    let sweep_summary = run_job(&deps, SCAN_TELEMETRY_JOB, json!({})).await?;
    assert!(sweep_summary.contains("1 projects"), "{sweep_summary}");
    let queued = take_queued_jobs(&pool).await?;
    assert!(
        queued.iter().any(|(name, data)| {
            name == SCAN_PROJECT_TELEMETRY_JOB
                && data.get("projectId").and_then(Value::as_str) == Some(project_str.as_str())
        }),
        "expected ScanProjectTelemetry queued, got: {queued:?}"
    );

    // 2. DataSecurity:ScanProjectTelemetry scans ClickHouse signals and writes stores, scans, findings.
    let scan_summary = run_job(
        &deps,
        SCAN_PROJECT_TELEMETRY_JOB,
        json!({ "projectId": project_str }),
    )
    .await?;
    assert!(
        scan_summary.contains("7 telemetry stores scanned"),
        "expected 5 stores (Logs, Traces, AI Conversations, Metrics, Session Replays), the AI calls of the restricted service and the logs of the deleted one that has a store, got: {scan_summary}"
    );

    // Verify stores created (and disabled Exceptions store had 0 scans).
    let stores: Vec<(Uuid, String, String, Option<Value>)> = sqlx::query_as(
        r#"SELECT "_id", "kind", "storeKey", "contentScanState"
           FROM "DataStore"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?;
    let kinds: Vec<&str> = stores.iter().map(|(_, k, _, _)| k.as_str()).collect();
    assert!(kinds.contains(&"Logs"), "{kinds:?}");
    assert!(kinds.contains(&"Traces"), "{kinds:?}");
    assert!(kinds.contains(&"AI Conversations"), "{kinds:?}");
    assert!(kinds.contains(&"Metrics"), "{kinds:?}");
    assert!(kinds.contains(&"Session Replays"), "{kinds:?}");

    // The restricted service has one store, which says why nothing of it was read; the logs of
    // the deleted service were read, and say that it is gone.
    let known = ou_testkit::ScanWarnings::read()?;
    for (service, kind, status, read_and_found, warning) in [
        (
            private_llm_svc,
            "AI Conversations",
            "Partly succeeded",
            0,
            "telemetryRestrictedConversations",
        ),
        (retired_svc, "Logs", "Succeeded", 1, "telemetryServiceGone"),
    ] {
        let scans: Vec<(String, String, i64, i64, Value)> = sqlx::query_as(
            r#"SELECT ds."kind", scan."status", scan."rowsRead"::int8, scan."findingsFound"::int8,
                      scan."warnings"
               FROM "DataSecurityScan" scan
               JOIN "DataStore" ds ON ds."_id" = scan."dataStoreId"
               WHERE ds."serviceId" = $1"#,
        )
        .bind(service)
        .fetch_all(&pool)
        .await?;
        let [(of_kind, says, rows_read, found, warnings)] = scans.as_slice() else {
            return Err(format!("expected one scan of {kind}: {scans:?}").into());
        };
        assert_eq!((of_kind.as_str(), says.as_str()), (kind, status));
        assert_eq!((*rows_read, *found), (read_and_found, read_and_found));
        let warnings: Vec<String> = serde_json::from_value(warnings.clone())?;
        let keys: Vec<Option<&str>> = warnings.iter().map(|said| known.key_of(said)).collect();
        assert_eq!(keys, [Some(warning)], "{warnings:?}");
    }

    // A service that was deleted before its first scan gets no store, and the others are scanned.
    let stores_of_unseen: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "DataStore" WHERE "serviceId" = $1"#)
            .bind(unseen_svc)
            .fetch_one(&pool)
            .await?;
    assert_eq!(stores_of_unseen, 0);

    // Metric rotation cursor was persisted on Metrics store.
    let metrics_store = stores
        .iter()
        .find(|(_, k, _, _)| k == "Metrics")
        .ok_or("missing Metrics store")?;
    assert!(
        metrics_store
            .3
            .as_ref()
            .and_then(|s| s.get("metricRotationCursor"))
            .and_then(Value::as_u64)
            .is_some(),
        "expected metricRotationCursor in contentScanState, got: {:?}",
        metrics_store.3
    );

    // Disabled Exceptions store was NOT scanned.
    let disabled_scans: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "DataSecurityScan" WHERE "dataStoreId" = $1"#)
            .bind(disabled_exceptions_store)
            .fetch_one(&pool)
            .await?;
    assert_eq!(disabled_scans, 0);

    // Telemetry scans recorded with kind = 'Telemetry' and status = 'Succeeded'.
    let completed_scans: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "DataSecurityScan"
           WHERE "projectId" = $1 AND "kind" = 'Telemetry' AND "status" = 'Succeeded'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(completed_scans, 6);

    // Findings recorded with populated sampleRecords and NO raw emails in maskedSamples.
    let findings = sqlx::query(
        r#"SELECT f."_id", s."kind", f."location", f."dataTypeId", f."maskedSamples",
                  f."sampleRecords", f."isScrubbed"
           FROM "DataStoreFinding" f
           JOIN "DataStore" s ON s."_id" = f."dataStoreId"
           WHERE f."projectId" = $1 AND f."deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?;
    assert!(
        findings.len() >= 6,
        "expected >= 6 findings, got {}",
        findings.len()
    );
    for row in &findings {
        let masked: Option<Value> = row.try_get("maskedSamples")?;
        let masked_str = masked.map(|v| v.to_string()).unwrap_or_default();
        assert!(
            !masked_str.contains("acme-corp.io"),
            "raw email leaked: {masked_str}"
        );
        let sample_records: Option<Value> = row.try_get("sampleRecords")?;
        assert!(
            sample_records
                .as_ref()
                .and_then(Value::as_array)
                .is_some_and(|arr| !arr.is_empty()),
            "expected non-empty sampleRecords on finding at {:?}",
            row.try_get::<String, _>("location")?
        );
    }

    // DataSecurity:EvaluateProject was queued.
    let after_scan_jobs = take_queued_jobs(&pool).await?;
    assert!(
        after_scan_jobs
            .iter()
            .any(|(name, _)| name == "DataSecurity:EvaluateProject"),
        "expected EvaluateProject queued, got: {after_scan_jobs:?}"
    );

    // 3. Adding a covering LogScrubRule causes the next scan to mark matching findings isScrubbed = true.
    let first_cursor = metrics_store
        .3
        .as_ref()
        .and_then(|s| s.get("metricRotationCursor"))
        .and_then(Value::as_u64)
        .ok_or("missing first metricRotationCursor")?;

    sqlx::query(
        r#"INSERT INTO "LogScrubRule" ("_id", "version", "projectId", "name", "patternType",
               "scrubAction", "fieldsToScrub", "isEnabled", "sortOrder")
           VALUES ($1, 1, $2, 'Scrub emails', 'email', 'mask', 'both', true, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

    let _ = run_job(
        &deps,
        SCAN_PROJECT_TELEMETRY_JOB,
        json!({ "projectId": project_str }),
    )
    .await?;

    let second_cursor: Option<Value> =
        sqlx::query_scalar(r#"SELECT "contentScanState" FROM "DataStore" WHERE "_id" = $1"#)
            .bind(metrics_store.0)
            .fetch_one(&pool)
            .await?;
    let second_cursor = second_cursor
        .as_ref()
        .and_then(|s| s.get("metricRotationCursor"))
        .and_then(Value::as_u64)
        .ok_or("missing second metricRotationCursor")?;
    assert_ne!(
        first_cursor, second_cursor,
        "metricRotationCursor should advance across scans"
    );

    let scrubbed_log_findings: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)
           FROM "DataStoreFinding" f
           JOIN "DataStore" s ON s."_id" = f."dataStoreId"
           WHERE f."projectId" = $1 AND s."kind" = 'Logs'
             AND f."dataTypeId" = 'email-address' AND f."isScrubbed" = true"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        scrubbed_log_findings >= 2,
        "expected log email findings marked isScrubbed = true, got {scrubbed_log_findings}"
    );

    Ok(())
}

/// What a telemetry store's **Scan Exclusions** name is not scanned until it is taken off them,
/// and the scan's record names the service it read.
#[tokio::test]
async fn a_telemetry_scan_leaves_out_what_its_store_excludes() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let (_service, deps) = build_service_and_deps(&pool, ch.clone()).await?;
    let (project_id, checkout) = (Uuid::new_v4(), Uuid::new_v4());
    let (project, service) = (project_id.to_string(), checkout.to_string());
    let now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "isBlocked")
           VALUES ($1, 1, 'Acme Shop', 'acme-shop', false)"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "lastSeenAt")
           VALUES ($1, 1, $2, 'checkout', 'checkout', now())"#,
    )
    .bind(checkout)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let logs_store = Uuid::new_v4();
    for (id, store_kind, exclusions) in [
        (logs_store, kind::TELEMETRY_LOGS, json!(["user.email"])),
        (Uuid::new_v4(), kind::TELEMETRY_TRACES, json!([])),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "serviceId", "isContentScanEnabled", "scanExclusions", "isArchived")
               VALUES ($1, 1, $2, $4, $3, $4, $5, true, $6, false)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(telemetry_store_key(&service, store_kind))
        .bind(store_kind)
        .bind(checkout)
        .bind(exclusions)
        .execute(&pool)
        .await?;
    }
    let attributes =
        json!({ "user.email": "ada@acme-corp.io", "contact.email": "bob@acme-corp.io" });
    let at = now - Duration::minutes(5);
    let log = log_row(&project, &service, "Order shipped", attributes.clone(), at);
    let span = span_row(&project, &service, "POST /pay", attributes, false, at);
    store_ch_rows(&ch, "LogItemV3Local", &[log]).await?;
    store_ch_rows(&ch, "SpanItemV3Local", &[span]).await?;

    let scanned = || async {
        let data = json!({ "projectId": project });
        run_job(&deps, SCAN_PROJECT_TELEMETRY_JOB, data).await?;
        let found: Vec<(String, String)> = sqlx::query_as(
            r#"SELECT s."kind", f."location" FROM "DataStoreFinding" f
               JOIN "DataStore" s ON s."_id" = f."dataStoreId"
               WHERE f."projectId" = $1 AND f."dataTypeId" = 'email-address'
               ORDER BY 1, 2"#,
        )
        .bind(project_id)
        .fetch_all(&pool)
        .await?;
        TestResult::Ok(found)
    };
    let found = |kind: &str, place: &str| (kind.to_string(), format!("attributes.{place}"));
    assert_eq!(
        scanned().await?,
        [
            found("Logs", "contact.email"),
            found("Traces", "contact.email"),
            found("Traces", "user.email"),
        ],
    );

    let read_log: Value =
        sqlx::query_scalar(r#"SELECT "readLog" FROM "DataSecurityScan" WHERE "dataStoreId" = $1"#)
            .bind(logs_store)
            .fetch_one(&pool)
            .await?;
    let line = read_log[0].as_str().unwrap_or_default();
    let read = format!(
        "service \"checkout\" ({service}): read the 1 newest logs of the 1 written between "
    );
    assert!(line.starts_with(&read), "{read_log}");
    // Its spans hold the same addresses, and are no copy of its logs.
    let (fingerprints, records): (Value, Option<i64>) = sqlx::query_as(
        r#"SELECT "fingerprints", "estimatedRecords"::int8 FROM "DataStore" WHERE "_id" = $1"#,
    )
    .bind(logs_store)
    .fetch_one(&pool)
    .await?;
    assert_eq!((fingerprints, records), (json!({}), None));

    sqlx::query(r#"UPDATE "DataStore" SET "scanExclusions" = NULL WHERE "_id" = $1"#)
        .bind(logs_store)
        .execute(&pool)
        .await?;
    assert!(scanned().await?.contains(&found("Logs", "user.email")));
    Ok(())
}

#[tokio::test]
async fn finding_telemetry_action_routes_cover_occurrences_scrub_proof_and_metric_drop(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let (service, deps) = build_service_and_deps(&pool, ch.clone()).await?;
    let router = build_platform_router(&pool, service, &ch_db, ch.clone());

    let project_id = Uuid::new_v4();
    let project_str: &'static str = Box::leak(project_id.to_string().into_boxed_str());
    let svc_id = Uuid::new_v4();
    let svc_str = svc_id.to_string();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "isBlocked")
           VALUES ($1, 1, 'Checkout Co', 'checkout-co', false)"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "lastSeenAt")
           VALUES ($1, 1, $2, 'checkout-svc', 'checkout-svc', now())"#,
    )
    .bind(svc_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Seed MonitorStatus + Metric Monitor + Dashboard reading the leaky metric name.
    let status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "priority")
           VALUES ($1, 1, $2, 'Operational', 'operational', '#00ff00', true, 1)"#,
    )
    .bind(status_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let monitor_id = Uuid::new_v4();
    let monitor_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": Uuid::new_v4().to_string(),
                    "metricMonitor": {
                        "metricViewConfig": {
                            "queryConfigs": [{
                                "metricQueryData": {
                                    "filterData": {
                                        "metricName": "req.helen@acme-corp.io.count"
                                    }
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId", "monitorSteps")
           VALUES ($1, 1, $2, 'Leaky Metric Monitor', 'leaky-metric-monitor', 'Metrics', $3, $4)"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(status_id)
    .bind(monitor_steps)
    .execute(&pool)
    .await?;

    let dashboard_id = Uuid::new_v4();
    let dashboard_config = json!({
        "components": [{
            "componentId": Uuid::new_v4().to_string(),
            "componentType": "Chart",
            "title": "Customer Requests",
            "arguments": {
                "metricQueryConfig": [{
                    "metricQueryData": {
                        "filterData": {
                            "metricName": "req.helen@acme-corp.io.count"
                        }
                    }
                }]
            }
        }]
    });
    sqlx::query(
        r#"INSERT INTO "Dashboard" ("_id", "version", "projectId", "name", "slug", "dashboardViewConfig")
           VALUES ($1, 1, $2, 'Checkout Overview', 'checkout-overview', $3)"#,
    )
    .bind(dashboard_id)
    .bind(project_id)
    .bind(dashboard_config)
    .execute(&pool)
    .await?;

    // Seed ClickHouse logs (matching + clean rows for overreach verification) and metrics.
    store_ch_rows(
        &ch,
        "LogItemV3Local",
        &[
            log_row(
                project_str,
                &svc_str,
                "Order confirmed for helen@acme-corp.io",
                json!({ "user.email": "helen@acme-corp.io" }),
                now - Duration::minutes(12),
            ),
            log_row(
                project_str,
                &svc_str,
                "Order confirmed for ivan@acme-corp.io",
                json!({ "user.email": "ivan@acme-corp.io" }),
                now - Duration::minutes(11),
            ),
            log_row(
                project_str,
                &svc_str,
                "Cache warm completed in 14ms",
                json!({ "user.email": "anonymous-guest" }),
                now - Duration::minutes(10),
            ),
            log_row(
                project_str,
                &svc_str,
                "Background worker tick ok",
                json!({ "user.email": "system-health" }),
                now - Duration::minutes(9),
            ),
        ],
    )
    .await?;

    store_ch_rows(
        &ch,
        "MetricItemV3Local",
        &[
            metric_row(
                project_str,
                &svc_str,
                "req.helen@acme-corp.io.count",
                json!({ "env": "prod" }),
                now - Duration::minutes(8),
            ),
            metric_row(
                project_str,
                &svc_str,
                "http.server.duration",
                json!({ "customer.email": "helen@acme-corp.io" }),
                now - Duration::minutes(7),
            ),
        ],
    )
    .await?;

    // Run telemetry scanner to produce real DataStore + DataStoreFinding rows with sampleRecords.
    let scan_summary = run_job(
        &deps,
        SCAN_PROJECT_TELEMETRY_JOB,
        json!({ "projectId": project_str }),
    )
    .await?;
    let _ = take_queued_jobs(&pool).await?;

    let all_findings: Vec<(Uuid, String, String, String)> = sqlx::query_as(
        r#"SELECT f."_id", s."kind", f."location", f."dataTypeId"
           FROM "DataStoreFinding" f
           JOIN "DataStore" s ON s."_id" = f."dataStoreId"
           WHERE f."projectId" = $1 AND f."deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?;

    let log_attr_finding = all_findings
        .iter()
        .find(|(_, k, loc, dt)| {
            k == "Logs" && loc == "attributes.user.email" && dt == "email-address"
        })
        .map(|(id, _, _, _)| *id)
        .ok_or_else(|| {
            format!("missing log attr finding; summary={scan_summary}; all={all_findings:?}")
        })?;

    let metric_attr_finding = all_findings
        .iter()
        .find(|(_, k, loc, dt)| {
            k == "Metrics" && loc == "attributes.customer.email" && dt == "email-address"
        })
        .map(|(id, _, _, _)| *id)
        .ok_or_else(|| {
            format!("missing metric attr finding; summary={scan_summary}; all={all_findings:?}")
        })?;

    let metric_name_finding = all_findings
        .iter()
        .find(|(_, k, loc, dt)| k == "Metrics" && loc == "name" && dt == "email-address")
        .map(|(id, _, _, _)| *id)
        .ok_or_else(|| {
            format!("missing metric name finding; summary={scan_summary}; all={all_findings:?}")
        })?;

    let log_store_id: Uuid =
        sqlx::query_scalar(r#"SELECT "dataStoreId" FROM "DataStoreFinding" WHERE "_id" = $1"#)
            .bind(log_attr_finding)
            .fetch_one(&pool)
            .await?;

    // Seed a model-found finding to test ModelUnavailable in occurrences.
    let model_finding_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStoreFinding"
               ("_id", "version", "projectId", "dataStoreId", "findingKey", "location",
                "locationKind", "dataTypeId", "dataTypeName", "matchCount", "isFoundByModel")
           VALUES ($1, 1, $2, $3, 'model-person-name', 'body', 'Field', 'person-name',
                'Person name', 2, true)"#,
    )
    .bind(model_finding_id)
    .bind(project_id)
    .bind(log_store_id)
    .execute(&pool)
    .await?;

    let owner_user = insert_user(&pool).await?;
    let viewer_user = insert_user(&pool).await?;
    let findings_only_user = insert_user(&pool).await?;
    let outsider_user = insert_user(&pool).await?;

    let owner = member_headers(owner_user, project_str, "ProjectOwner");
    let viewer = member_headers(viewer_user, project_str, "SecurityViewer");
    let findings_no_logs = member_headers(
        findings_only_user,
        project_str,
        "ReadDataStoreFinding,ReadDataStore",
    );
    let no_ds_perm = member_headers(outsider_user, project_str, "ReadMonitor");

    // ------------------------------------------------------------------
    // 1. POST /api/data-store-finding/:id/occurrences
    // ------------------------------------------------------------------
    let (status, _) = post_api(
        &router,
        &no_ds_perm,
        &format!("/data-store-finding/{log_attr_finding}/occurrences"),
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (status, no_telemetry) = post_api(
        &router,
        &findings_no_logs,
        &format!("/data-store-finding/{log_attr_finding}/occurrences"),
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{no_telemetry}");
    assert_eq!(
        no_telemetry["unavailableReason"],
        json!("NoTelemetryAccess")
    );
    assert_eq!(no_telemetry["occurrences"], json!([]));

    // To who reads the logs, but only the stores of a label that this one does not carry, the
    // finding is not there.
    let other_label = Uuid::new_v4().to_string();
    let of_another_label = member_with_grants(
        insert_user(&pool).await?,
        project_str,
        &[
            ("SecurityMember", &[other_label.clone()][..]),
            ("ReadTelemetryServiceLog", &[][..]),
        ],
    );
    let (status, not_found) = post_api(
        &router,
        &of_another_label,
        &format!("/data-store-finding/{log_attr_finding}/occurrences"),
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{not_found}");
    assert_eq!(not_found["error"], json!("Finding not found."));

    let (status, occ) = post_api(
        &router,
        &owner,
        &format!("/data-store-finding/{log_attr_finding}/occurrences"),
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{occ}");
    assert_eq!(occ["source"], json!("SampledRecords"));
    let occ_list = occ["occurrences"].as_array().ok_or("occurrences array")?;
    assert!(!occ_list.is_empty(), "{occ}");
    let occ_text = occ.to_string();
    assert!(
        !occ_text.contains("helen@acme-corp.io") && !occ_text.contains("ivan@acme-corp.io"),
        "raw email must never appear in occurrences response: {occ_text}"
    );
    assert!(
        occ_list[0]["excerpt"]["parts"]
            .as_array()
            .is_some_and(|parts| parts.iter().any(|p| p["kind"] == json!("Match"))),
        "expected Match excerpt part: {occ}"
    );

    let (status, model_occ) = post_api(
        &router,
        &owner,
        &format!("/data-store-finding/{model_finding_id}/occurrences"),
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{model_occ}");
    assert_eq!(model_occ["unavailableReason"], json!("ModelUnavailable"));

    // ------------------------------------------------------------------
    // 2. POST /api/data-store-finding/:id/scrub-impact
    // ------------------------------------------------------------------
    let (status, impact) = post_api(
        &router,
        &owner,
        &format!("/data-store-finding/{log_attr_finding}/scrub-impact"),
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{impact}");
    assert_eq!(impact["isAvailable"], json!(true));
    assert!(
        impact["rule"]["name"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
        "{impact}"
    );
    let proof = &impact["rule"]["proof"];
    assert!(proof["recordsRead"].as_u64().unwrap_or(0) >= 2, "{impact}");
    assert!(
        proof["findingRecordsRead"].as_u64().unwrap_or(0) >= 1,
        "{proof}"
    );
    assert!(
        proof["valuesWithData"].as_u64().unwrap_or(0) >= 1,
        "{proof}"
    );
    assert_eq!(proof["valuesStillWithData"], json!(0), "{proof}");
    assert!(proof["otherValues"].as_u64().unwrap_or(0) >= 1, "{proof}");
    assert_eq!(proof["otherValuesChanged"], json!(0), "{proof}");

    // ------------------------------------------------------------------
    // 3. POST /api/data-store-finding/:id/scrub (Logs + Metrics + idempotency + RBAC)
    // ------------------------------------------------------------------
    let (status, _) = post_api(
        &router,
        &viewer,
        &format!("/data-store-finding/{log_attr_finding}/scrub"),
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (status, scrubbed) = post_api(
        &router,
        &owner,
        &format!("/data-store-finding/{log_attr_finding}/scrub"),
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{scrubbed}");
    let created_rule_id = scrubbed["scrubRuleId"]
        .as_str()
        .ok_or("missing scrubRuleId")?
        .to_string();
    assert_eq!(scrubbed["signal"], json!("log"));

    let rule_row = sqlx::query(
        r#"SELECT "patternType", "scrubAction", "isEnabled", "proof"
           FROM "LogScrubRule"
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&created_rule_id)?)
    .fetch_one(&pool)
    .await?;
    assert_eq!(rule_row.try_get::<String, _>("patternType")?, "email");
    assert_eq!(rule_row.try_get::<String, _>("scrubAction")?, "mask");
    assert!(rule_row.try_get::<bool, _>("isEnabled")?);
    let saved_proof: Value = rule_row
        .try_get::<Option<Value>, _>("proof")?
        .ok_or("expected proof persisted on LogScrubRule")?;
    assert_eq!(saved_proof["version"], json!(1), "{saved_proof}");
    assert!(
        saved_proof["valuesWithData"].as_u64().unwrap_or(0) >= 1,
        "{saved_proof}"
    );
    assert_eq!(
        saved_proof["valuesStillWithData"],
        json!(0),
        "{saved_proof}"
    );

    let is_scrubbed: bool =
        sqlx::query_scalar(r#"SELECT "isScrubbed" FROM "DataStoreFinding" WHERE "_id" = $1"#)
            .bind(log_attr_finding)
            .fetch_one(&pool)
            .await?;
    assert!(is_scrubbed);

    let scrub_jobs = take_queued_jobs(&pool).await?;
    assert!(
        scrub_jobs
            .iter()
            .any(|(name, _)| name == "DataSecurity:EvaluateProject"),
        "{scrub_jobs:?}"
    );

    // Second call is idempotent: returns the existing covering rule and creates no duplicate.
    let (status, second_scrub) = post_api(
        &router,
        &owner,
        &format!("/data-store-finding/{log_attr_finding}/scrub"),
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{second_scrub}");
    assert_eq!(second_scrub["scrubRuleId"], json!(created_rule_id));
    let log_rule_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "LogScrubRule" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(log_rule_count, 1);

    // Scrubbing a Telemetry Metrics attribute finding creates a RedactAttribute MetricPipelineRule.
    let (status, metric_scrub) = post_api(
        &router,
        &owner,
        &format!("/data-store-finding/{metric_attr_finding}/scrub"),
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{metric_scrub}");
    assert_eq!(metric_scrub["signal"], json!("metric"));
    let metric_rule_id = Uuid::parse_str(
        metric_scrub["scrubRuleId"]
            .as_str()
            .ok_or("missing metric scrubRuleId")?,
    )?;
    let metric_rule_row = sqlx::query(
        r#"SELECT "ruleType", "addAttributeKey", "redactReplacement", "filterCondition", "filters"
           FROM "MetricPipelineRule"
           WHERE "_id" = $1"#,
    )
    .bind(metric_rule_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        metric_rule_row.try_get::<String, _>("ruleType")?,
        "RedactAttribute"
    );
    assert_eq!(
        metric_rule_row
            .try_get::<Option<String>, _>("addAttributeKey")?
            .as_deref(),
        Some("customer.email")
    );
    assert_eq!(
        metric_rule_row
            .try_get::<Option<String>, _>("redactReplacement")?
            .as_deref(),
        Some("[REDACTED]")
    );
    assert_eq!(
        metric_rule_row
            .try_get::<Option<String>, _>("filterCondition")?
            .as_deref(),
        Some("All")
    );
    let filters: Value = metric_rule_row
        .try_get::<Option<Value>, _>("filters")?
        .unwrap_or(Value::Null);
    assert!(
        filters.as_array().is_some_and(|arr| !arr.is_empty()),
        "expected non-empty filters on MetricPipelineRule, got: {filters}"
    );

    // ------------------------------------------------------------------
    // 4. POST /api/data-store-finding/:id/drop-metric-impact
    // ------------------------------------------------------------------
    let (status, not_metric_name) = post_api(
        &router,
        &owner,
        &format!("/data-store-finding/{log_attr_finding}/drop-metric-impact"),
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{not_metric_name}");
    assert_eq!(not_metric_name["isAvailable"], json!(false));
    assert_eq!(
        not_metric_name["unavailableReason"],
        json!("NotAMetricName")
    );

    let (status, drop_impact) = post_api(
        &router,
        &owner,
        &format!("/data-store-finding/{metric_name_finding}/drop-metric-impact"),
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{drop_impact}");
    assert_eq!(drop_impact["isAvailable"], json!(true));
    assert_eq!(drop_impact["metricsCounted"], json!(true));
    assert!(
        drop_impact["metricsMatched"].as_u64().unwrap_or(0) >= 1,
        "{drop_impact}"
    );
    assert!(
        drop_impact["monitors"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|m| m["id"] == json!(monitor_id.to_string()))),
        "expected monitor reader in drop-metric-impact: {drop_impact}"
    );
    assert!(
        drop_impact["dashboards"].as_array().is_some_and(|arr| arr
            .iter()
            .any(|d| d["id"] == json!(dashboard_id.to_string()))),
        "expected dashboard reader in drop-metric-impact: {drop_impact}"
    );
    // Raw metric name containing the email must NEVER appear in the impact payload.
    assert!(
        !drop_impact.to_string().contains("helen@acme-corp.io"),
        "raw metric name leaked in drop-metric-impact: {drop_impact}"
    );

    // ------------------------------------------------------------------
    // 5. POST /api/data-store-finding/:id/drop-metric
    // ------------------------------------------------------------------
    let (status, unconfirmed) = post_api(
        &router,
        &owner,
        &format!("/data-store-finding/{metric_name_finding}/drop-metric"),
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{unconfirmed}");
    assert_eq!(
        unconfirmed["error"],
        json!("Dropping these metrics loses their new data points for good. Confirm that you want them dropped.")
    );
    let drop_rules_before: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "MetricPipelineRule" WHERE "projectId" = $1 AND "ruleType" = 'Drop'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(drop_rules_before, 0);

    let _ = take_queued_jobs(&pool).await?;
    let (status, dropped) = post_api(
        &router,
        &owner,
        &format!("/data-store-finding/{metric_name_finding}/drop-metric"),
        json!({ "confirmDataLoss": true }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{dropped}");
    let drop_rule_id = dropped["ruleId"]
        .as_str()
        .ok_or("missing drop ruleId")?
        .to_string();

    let drop_rule_type: String =
        sqlx::query_scalar(r#"SELECT "ruleType" FROM "MetricPipelineRule" WHERE "_id" = $1"#)
            .bind(Uuid::parse_str(&drop_rule_id)?)
            .fetch_one(&pool)
            .await?;
    assert_eq!(drop_rule_type, "Drop");

    let metric_name_scrubbed: bool =
        sqlx::query_scalar(r#"SELECT "isScrubbed" FROM "DataStoreFinding" WHERE "_id" = $1"#)
            .bind(metric_name_finding)
            .fetch_one(&pool)
            .await?;
    assert!(metric_name_scrubbed);

    let drop_jobs = take_queued_jobs(&pool).await?;
    assert!(
        drop_jobs
            .iter()
            .any(|(name, _)| name == "DataSecurity:EvaluateProject"),
        "{drop_jobs:?}"
    );

    // Second drop-metric call is idempotent (returns existing Drop rule, no duplicate).
    let (status, second_drop) = post_api(
        &router,
        &owner,
        &format!("/data-store-finding/{metric_name_finding}/drop-metric"),
        json!({ "confirmDataLoss": true }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{second_drop}");
    assert_eq!(second_drop["ruleId"], json!(drop_rule_id));

    Ok(())
}
