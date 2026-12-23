//! Security & RBAC regression tests for Phase 2 Audit Wave 1A P0 issues:
//! - #16096 (DA-01): Prometheus & Loki bounded timestamp parsing & DoS prevention
//! - #16097 (DA-02): Label-scoped `@OwnedThrough` RBAC on `/telemetry/traces/health`
//!   and `/telemetry/llm/setup-check`
//! - #16098 (DA-03): Mandatory `rumApplicationId`, RBAC, retention-aware range bounds,
//!   Session Replay Growth plan gate, accurate `sessionsInRange`, and per-app
//!   `canReadIdentifiedUserLabel` across `/telemetry/rum/product-analytics/*`
//! - #16100 (DA-05): Full `TelemetryException` edit RBAC (allow/block labels,
//!   `blocked_permissions`, read-for-write, read-only credential) on merge, unmerge,
//!   and merge-split.

use crate::common::{owner_headers, send_json, MockClickHouse, TEST_TENANT_ID};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use ou_analytics_api::caller::AuthenticatedCallers;
use ou_analytics_api::read_scope::PgResourceScopeStore;
use ou_analytics_api::scope::ScopeError;
use ou_analytics_api::{analytics_router, AnalyticsApiError, AnalyticsApiState};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{
    PermissionScope, PlanType, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Instant;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const LABEL_A: &str = "aaaa0000-1111-4000-8000-000000000001";
const LABEL_B: &str = "bbbb0000-1111-4000-8000-000000000002";
const SVC_A: &str = "22220000-1111-4000-8000-000000000001";
const SVC_B: &str = "22220000-1111-4000-8000-000000000002";
const APP_A: &str = "33330000-1111-4000-8000-000000000001";
const APP_B: &str = "33330000-1111-4000-8000-000000000002";
const APP_MISSING: &str = "33330000-1111-4000-8000-000000009999";

fn perm(name: &str, labels: &[&str], is_block: bool) -> UserPermission {
    UserPermission {
        permission: name.to_string(),
        label_ids: labels.iter().map(|s| (*s).to_string()).collect(),
        is_block_permission: is_block,
        scope: None,
        team_id: None,
        team_name: None,
    }
}

fn add_user(
    resolver: &InMemoryAuthResolver,
    project_id: &str,
    user_id: &str,
    permissions: Vec<UserPermission>,
) -> Result<String, Box<dyn std::error::Error>> {
    resolver.set_user_global_permissions(
        user_id,
        UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: Vec::new(),
        },
    );
    resolver.set_user_tenant_permissions(
        user_id,
        project_id,
        UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    Ok(format!("Bearer {token}"))
}

fn build_live_router(
    ch_client: ClickHouseClient,
    resolver: Arc<InMemoryAuthResolver>,
    pool: PgPool,
    billing_enabled: bool,
) -> Router {
    let callers = Arc::new(AuthenticatedCallers::new(
        resolver,
        Arc::new(PgResourceScopeStore::new(pool)),
    ));
    let state =
        Arc::new(AnalyticsApiState::new(ch_client, callers).with_billing_enabled(billing_enabled));
    analytics_router(state)
}

async fn seed_labeled_project_resources(pool: &PgPool, project_id: &str) -> TestResult {
    let mut conn = pool.acquire().await?;
    sqlx::query("SET session_replication_role = replica")
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1::uuid, NOW(), NOW(), 1, 'P0 Audit Project', $2)
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(project_id)
    .bind(format!("p0-audit-{}", &project_id[..8]))
    .execute(&mut *conn)
    .await?;

    for (lid, name) in [(LABEL_A, "team-a"), (LABEL_B, "team-b")] {
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "color")
               VALUES ($1::uuid, NOW(), NOW(), 1, $2::uuid, $3, $3, '#000000')
               ON CONFLICT ("_id") DO NOTHING"#,
        )
        .bind(lid)
        .bind(project_id)
        .bind(name)
        .execute(&mut *conn)
        .await?;
    }

    for (sid, name, lid) in [(SVC_A, "svc-a", LABEL_A), (SVC_B, "svc-b", LABEL_B)] {
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "telemetryServiceName", "serviceColor")
               VALUES ($1::uuid, NOW(), NOW(), 1, $2::uuid, $3, $3, $3, '#6366f1')
               ON CONFLICT ("_id") DO NOTHING"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ServiceLabel" ("serviceId", "labelId")
               VALUES ($1::uuid, $2::uuid)
               ON CONFLICT DO NOTHING"#,
        )
        .bind(sid)
        .bind(lid)
        .execute(&mut *conn)
        .await?;
    }

    for (aid, name, lid, retention_months) in [
        (APP_A, "app-a", LABEL_A, 6i32),
        (APP_B, "app-b", LABEL_B, 25i32),
    ] {
        sqlx::query(
            r#"INSERT INTO "RumApplication" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "appIdentifier", "productAnalyticsRetentionInMonths")
               VALUES ($1::uuid, NOW(), NOW(), 1, $2::uuid, $3, $3, $3, $4)
               ON CONFLICT ("_id") DO NOTHING"#,
        )
        .bind(aid)
        .bind(project_id)
        .bind(name)
        .bind(retention_months)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            r#"INSERT INTO "RumApplicationLabel" ("rumApplicationId", "labelId")
               VALUES ($1::uuid, $2::uuid)
               ON CONFLICT DO NOTHING"#,
        )
        .bind(aid)
        .bind(lid)
        .execute(&mut *conn)
        .await?;
    }

    sqlx::query("RESET session_replication_role")
        .execute(&mut *conn)
        .await?;
    Ok(())
}

// ============================================================================
// #16096 (DA-01): Prometheus & Loki DoS / Extreme Timestamp Protection
// ============================================================================

#[tokio::test]
async fn da01_prometheus_and_loki_reject_dos_and_out_of_range_timestamps() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = mock.router()?;
    let hdrs = owner_headers();

    let started = Instant::now();
    for uri in [
        // Exact P0 infinite-loop & OOM-abort vectors from #16096
        "/prometheus/api/v1/query_range?query=up&start=1e30&end=1e30&step=60",
        "/prometheus/api/v1/query_range?query=up&start=-1e30&end=0&step=60",
        "/prometheus/api/v1/query_range?query=up&start=NaN&end=1000&step=60",
        "/prometheus/api/v1/query_range?query=up&start=inf&end=1000&step=60",
        "/prometheus/api/v1/query_range?query=up&start=9223372036854775&end=9223372036854775&step=60",
        "/prometheus/api/v1/query_range?query=up&start=2000&end=1000&step=60",
        "/prometheus/api/v1/query_range?query=up&start=0&end=11000&step=1",
        // Bounded timestamps across all remaining Prometheus endpoints
        "/prometheus/api/v1/query?query=up&time=1e30",
        "/prometheus/api/v1/query?query=up&time=-1e30",
        "/prometheus/api/v1/series?match[]=up&start=1e30",
        "/prometheus/api/v1/series?match[]=up&start=2000&end=1000",
        "/prometheus/api/v1/labels?start=-1e30",
        "/prometheus/api/v1/labels?start=2000&end=1000",
        "/prometheus/api/v1/label/job/values?end=1e30",
        "/prometheus/api/v1/label/job/values?start=2000&end=1000",
        // Bounded timestamps across all Loki endpoints
        "/loki/loki/api/v1/query?query=rate(%7Bjob%3D%22api%22%7D%5B1m%5D)&time=1e30",
        "/loki/loki/api/v1/query_range?query=%7Bjob%3D%22api%22%7D&start=1e30&end=1e30",
        "/loki/loki/api/v1/query_range?query=%7Bjob%3D%22api%22%7D&start=-1e30&end=0",
        "/loki/loki/api/v1/query_range?query=%7Bjob%3D%22api%22%7D&start=2000&end=1000",
        "/loki/loki/api/v1/labels?start=1e30",
        "/loki/loki/api/v1/label/job/values?end=-1",
        "/loki/loki/api/v1/series?start=2000&end=1000",
    ] {
        let (st, body) = send_json(&router, Method::GET, uri, &hdrs, None).await?;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "expected 400 Bad Request for {uri}, got {st}: {body}"
        );
    }
    assert!(
        started.elapsed().as_secs() < 5,
        "extreme timestamp rejection took too long: {:?}",
        started.elapsed()
    );
    assert_eq!(
        mock.request_count(),
        0,
        "invalid timestamps must be rejected before hitting ClickHouse"
    );

    // Valid edge timestamp (epoch 0) still succeeds cleanly.
    let (st_ok, body_ok) = send_json(
        &router,
        Method::GET,
        "/prometheus/api/v1/query_range?query=up&start=0&end=0&step=60",
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(
        st_ok,
        StatusCode::OK,
        "epoch 0 query_range failed: {body_ok}"
    );
    Ok(())
}

// ============================================================================
// #16097 (DA-02): Label-Scoped RBAC on /telemetry/traces/health & /telemetry/llm/setup-check
// ============================================================================

#[tokio::test]
async fn da02_traces_health_and_llm_setup_check_enforce_label_scoped_rbac() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch_client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed_labeled_project_resources(&pool, TEST_TENANT_ID).await?;

    let now = Utc::now();
    let t = now - Duration::minutes(5);
    let ts_str = t.format("%Y-%m-%d %H:%M:%S%.6f").to_string();
    let ts_ns = t.timestamp_nanos_opt().unwrap_or(0);
    let start_iso = (now - Duration::hours(1)).to_rfc3339();
    let end_iso = (now + Duration::minutes(5)).to_rfc3339();

    // Seed spans, logs, and LLM metrics for BOTH SVC_A (Label A) and SVC_B (Label B).
    for (sid, trace_id, span_id, metric_name, llm_sys) in [
        (
            SVC_A,
            "trace-a-1",
            "span-a-1",
            "claude_code.token.usage",
            "anthropic",
        ),
        (
            SVC_B,
            "trace-b-1",
            "span-b-1",
            "codex.token.usage",
            "openai",
        ),
    ] {
        let span = json!({
            "projectId": TEST_TENANT_ID,
            "primaryEntityId": sid,
            "primaryEntityType": "Service",
            "traceId": trace_id,
            "spanId": span_id,
            "parentSpanId": "",
            "isRootSpan": true,
            "startTime": ts_str,
            "endTime": ts_str,
            "startTimeUnixNano": ts_ns,
            "endTimeUnixNano": ts_ns + 5_000_000,
            "durationUnixNano": 5_000_000,
            "name": "llm.chat",
            "kind": "SPAN_KIND_CLIENT",
            "statusCode": 1,
            "isLlmSpan": true,
            "llmSystem": llm_sys,
            "llmCallKind": "answer",
            "llmUserMessagePreview": "hello",
            "retentionDate": "2099-01-01 00:00:00"
        });
        ch_client
            .insert_json_each_row_bytes("SpanItemV3", format!("{span}\n").as_bytes())
            .await?;

        let log = json!({
            "projectId": TEST_TENANT_ID,
            "primaryEntityId": sid,
            "primaryEntityType": "Service",
            "time": ts_str,
            "timeUnixNano": ts_ns,
            "traceId": trace_id,
            "spanId": span_id,
            "severityText": "INFO",
            "severityNumber": 9,
            "body": "correlated log",
            "retentionDate": "2099-01-01 00:00:00"
        });
        ch_client
            .insert_json_each_row_bytes("LogItemV3", format!("{log}\n").as_bytes())
            .await?;

        let metric = json!({
            "projectId": TEST_TENANT_ID,
            "primaryEntityId": sid,
            "primaryEntityType": "Service",
            "time": ts_str,
            "timeUnixNano": ts_ns,
            "name": metric_name,
            "metricPointType": "Sum",
            "value": 42.0,
            "retentionDate": "2099-01-01 00:00:00"
        });
        ch_client
            .insert_json_each_row_bytes("MetricItemV3", format!("{metric}\n").as_bytes())
            .await?;
    }

    let resolver = Arc::new(InMemoryAuthResolver::new(concat!(
        "da02-", "jwt-", "secret"
    )));
    resolver.add_project(ProjectAuthState {
        project_id: TEST_TENANT_ID.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });

    // User 1: Label A ONLY for traces, logs, and metrics.
    let u_label_a = add_user(
        &resolver,
        TEST_TENANT_ID,
        "11110000-0000-4000-8000-000000000001",
        vec![
            perm("ReadTelemetryServiceTraces", &[LABEL_A], false),
            perm("ReadTelemetryServiceLog", &[LABEL_A], false),
            perm("ReadTelemetryServiceMetrics", &[LABEL_A], false),
        ],
    )?;
    // User 2: Label A traces ONLY (NO log read, NO metric read).
    let u_trace_only = add_user(
        &resolver,
        TEST_TENANT_ID,
        "11110000-0000-4000-8000-000000000002",
        vec![perm("ReadTelemetryServiceTraces", &[LABEL_A], false)],
    )?;

    let router = build_live_router(ch_client, resolver, pool, false);
    let hdrs_a = [
        ("authorization", u_label_a.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];
    let hdrs_trace_only = [
        ("authorization", u_trace_only.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];

    // 1. Passing singular serviceId=SVC_B as Label-A caller must leak ZERO spans or logs!
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/traces/health",
        &hdrs_a,
        Some(json!({"serviceId": SVC_B, "startTime": start_iso, "endTime": end_iso})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let blocked_health: Value = serde_json::from_str(&body)?;
    assert_eq!(blocked_health["spanCount"], 0, "{blocked_health}");
    assert_eq!(blocked_health["traceCount"], 0, "{blocked_health}");
    assert_eq!(blocked_health["logCount"], 0, "{blocked_health}");

    // 2. Passing singular serviceId=SVC_A as Label-A caller returns SVC_A spans AND logs!
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/traces/health",
        &hdrs_a,
        Some(json!({"serviceId": SVC_A, "startTime": start_iso, "endTime": end_iso})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let allowed_health: Value = serde_json::from_str(&body)?;
    assert_eq!(allowed_health["spanCount"], 1, "{allowed_health}");
    assert_eq!(allowed_health["logCount"], 1, "{allowed_health}");

    // 3. Trace-only caller sees SVC_A spans, but ZERO log linkage counts (LogItemV3 denied)!
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/traces/health",
        &hdrs_trace_only,
        Some(json!({"serviceId": SVC_A, "startTime": start_iso, "endTime": end_iso})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let trace_only_health: Value = serde_json::from_str(&body)?;
    assert_eq!(trace_only_health["spanCount"], 1, "{trace_only_health}");
    assert_eq!(trace_only_health["logCount"], 0, "{trace_only_health}");
    assert!(
        trace_only_health["logsLinkedShare"].is_null(),
        "{trace_only_health}"
    );

    // 4. /telemetry/llm/setup-check for Label-A caller returns ONLY SVC_A spans and claude-code metric (NOT codex from SVC_B)!
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/llm/setup-check",
        &hdrs_a,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let setup_a: Value = serde_json::from_str(&body)?;
    assert_eq!(setup_a["apps"]["callsRecently"], 1, "{setup_a}");
    let sources: Vec<&str> = setup_a["metrics"]
        .as_array()
        .ok_or("metrics array")?
        .iter()
        .filter_map(|m| m["source"].as_str())
        .collect();
    assert_eq!(
        sources,
        vec!["claude-code"],
        "leaked SVC_B metric: {setup_a}"
    );

    // 5. /telemetry/llm/setup-check for trace-only caller returns spans for SVC_A and empty metrics!
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/llm/setup-check",
        &hdrs_trace_only,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let setup_no_met: Value = serde_json::from_str(&body)?;
    assert_eq!(setup_no_met["apps"]["callsRecently"], 1, "{setup_no_met}");
    assert_eq!(setup_no_met["metrics"], json!([]), "{setup_no_met}");

    Ok(())
}

// ============================================================================
// #16098 (DA-03): Product Analytics RBAC, Required App, Range, Plan Gate,
//                 Accurate sessionsInRange, and Per-App Identified User Labels
// ============================================================================

#[tokio::test]
async fn da03_product_analytics_enforces_rbac_range_plan_sessions_and_user_labels() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch_client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed_labeled_project_resources(&pool, TEST_TENANT_ID).await?;

    let now = Utc::now();
    let in_range_ts = (now - Duration::hours(1))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let old_ts_1 = (now - Duration::days(10))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let old_ts_2 = (now - Duration::days(12))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let start_iso = (now - Duration::days(2)).to_rfc3339();
    let end_iso = (now + Duration::minutes(5)).to_rfc3339();

    let alice_key = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let bob_key = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    // Seed 3 sessions for Alice on APP_A (1 inside [start, end], 2 outside) + 1 session for Bob on APP_B.
    for (app_id, sess_id, ukey, ts, label) in [
        (
            APP_A,
            "pa-a-1",
            alice_key,
            &in_range_ts,
            "alice@example.com",
        ),
        (
            APP_A,
            "pa-a-old-1",
            alice_key,
            &old_ts_1,
            "alice@example.com",
        ),
        (
            APP_A,
            "pa-a-old-2",
            alice_key,
            &old_ts_2,
            "alice@example.com",
        ),
        (APP_B, "pa-b-1", bob_key, &in_range_ts, "bob@secret.example"),
    ] {
        let pa_sess = json!({
            "projectId": TEST_TENANT_ID,
            "rumApplicationId": app_id,
            "sessionId": sess_id,
            "visitorId": "vis-1",
            "identifiedUserKey": ukey,
            "startTime": ts,
            "endTime": ts,
            "durationMs": 30000,
            "pageCount": 2,
            "errorCount": 0,
            "frustrationCount": 0,
            "entryPage": "/home",
            "pages": ["/home"],
            "isFinalized": 1,
            "deviceType": "desktop",
            "browserName": "Chrome",
            "osName": "Linux",
            "countryCode": "US",
            "appVersion": "1.0.0",
            "replayRetentionDate": "2099-01-01 00:00:00"
        });
        ch_client
            .insert_json_each_row_bytes(
                "RumProductAnalyticsSessionV1",
                format!("{pa_sess}\n").as_bytes(),
            )
            .await?;

        let replay_sess = json!({
            "projectId": TEST_TENANT_ID,
            "primaryEntityId": app_id,
            "rumApplicationId": app_id,
            "sessionId": sess_id,
            "visitorId": "vis-1",
            "identifiedUserKey": ukey,
            "identifiedUserLabel": label,
            "startTime": ts,
            "endTime": ts,
            "isFinalized": 1,
            "isPinnedCopy": 0,
            "deviceType": "desktop",
            "countryCode": "US",
            "version": 1,
            "retentionDate": "2099-01-01 00:00:00"
        });
        ch_client
            .insert_json_each_row_bytes("RumSessionV1", format!("{replay_sess}\n").as_bytes())
            .await?;
    }

    let resolver = Arc::new(InMemoryAuthResolver::new(concat!(
        "da03-", "jwt-", "secret"
    )));
    resolver.add_project(ProjectAuthState {
        project_id: TEST_TENANT_ID.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: false,
        requires_sso: false,
    });

    // User 1: ReadRumSessionReplay scoped to LABEL_A ONLY (no identity permission).
    let u_label_a_no_id = add_user(
        &resolver,
        TEST_TENANT_ID,
        "11110000-0000-4000-8000-000000000101",
        vec![perm("ReadRumSessionReplay", &[LABEL_A], false)],
    )?;
    // User 2: ReadRumSessionReplay project-wide, ReadRumSessionReplayPayload scoped to LABEL_A ONLY.
    let u_id_label_a = add_user(
        &resolver,
        TEST_TENANT_ID,
        "11110000-0000-4000-8000-000000000102",
        vec![
            perm("ReadRumSessionReplay", &[], false),
            perm("ReadRumSessionReplayPayload", &[LABEL_A], false),
        ],
    )?;
    // User 3: ReadRumSessionReplay + ReadRumSessionReplayPayload project-wide, but Payload BLOCKED on LABEL_A.
    let u_id_blocked_a = add_user(
        &resolver,
        TEST_TENANT_ID,
        "11110000-0000-4000-8000-000000000103",
        vec![
            perm("ReadRumSessionReplay", &[], false),
            perm("ReadRumSessionReplayPayload", &[], false),
            perm("ReadRumSessionReplayPayload", &[LABEL_A], true),
        ],
    )?;

    let router = build_live_router(ch_client.clone(), Arc::clone(&resolver), pool.clone(), true);
    let h_a_no_id = [
        ("authorization", u_label_a_no_id.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];
    let h_id_a = [
        ("authorization", u_id_label_a.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];
    let h_id_blk_a = [
        ("authorization", u_id_blocked_a.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];

    // 1. Omitting rumApplicationId is rejected with 400 on ALL 11 routes (closes P0 cross-app leak).
    for path in [
        "/telemetry/rum/product-analytics/summary",
        "/telemetry/rum/product-analytics/trend",
        "/telemetry/rum/product-analytics/breakdown",
        "/telemetry/rum/product-analytics/people",
        "/telemetry/rum/product-analytics/person",
        "/telemetry/rum/product-analytics/event-names",
        "/telemetry/rum/product-analytics/event-trend",
        "/telemetry/rum/product-analytics/event-breakdown",
        "/telemetry/rum/product-analytics/event-properties",
        "/telemetry/rum/product-analytics/funnel",
        "/telemetry/rum/product-analytics/retention",
    ] {
        let (st, body) =
            send_json(&router, Method::POST, path, &h_a_no_id, Some(json!({}))).await?;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "{path} allowed missing appId: {body}"
        );
    }

    // 2. Label-A caller is refused on APP_B AND on non-existent APP_MISSING with identical 422.
    for blocked_app in [APP_B, APP_MISSING] {
        let (st, body) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/product-analytics/summary",
            &h_a_no_id,
            Some(json!({"rumApplicationId": blocked_app, "startTime": start_iso, "endTime": end_iso})),
        )
        .await?;
        assert_eq!(
            st,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{blocked_app}: {body}"
        );
    }

    // 3. Retention months & range bounds: APP_A (6m -> max 400d) vs APP_B (25m -> max 775d).
    let (st_inv, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/product-analytics/summary",
        &h_a_no_id,
        Some(json!({"rumApplicationId": APP_A, "startTime": end_iso, "endTime": start_iso})),
    )
    .await?;
    assert_eq!(st_inv, StatusCode::BAD_REQUEST, "inverted range must fail");

    let too_wide_start = (now - Duration::days(450)).to_rfc3339();
    let (st_wide_a, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/product-analytics/summary",
        &h_a_no_id,
        Some(json!({"rumApplicationId": APP_A, "startTime": too_wide_start, "endTime": end_iso})),
    )
    .await?;
    assert_eq!(
        st_wide_a,
        StatusCode::BAD_REQUEST,
        "450d exceeds 6m app 400d cap"
    );

    let (st_wide_b, body_b) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/product-analytics/summary",
        &h_id_a,
        Some(json!({"rumApplicationId": APP_B, "startTime": too_wide_start, "endTime": end_iso})),
    )
    .await?;
    assert_eq!(
        st_wide_b,
        StatusCode::OK,
        "450d within 25m app 775d cap: {body_b}"
    );
    let sum_b: Value = serde_json::from_str(&body_b)?;
    assert_eq!(sum_b["retentionMonths"], 25, "{sum_b}");

    // 4. Accurate sessionsInRange (1) vs totalSessions (3) + identity privacy matrix.
    let (st, body_no_id) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/product-analytics/people",
        &h_a_no_id,
        Some(json!({"rumApplicationId": APP_A, "startTime": start_iso, "endTime": end_iso})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body_no_id}");
    let ppl_no_id: Value = serde_json::from_str(&body_no_id)?;
    assert_eq!(ppl_no_id["includesLabels"], false, "{ppl_no_id}");
    assert_eq!(ppl_no_id["retentionMonths"], 6, "{ppl_no_id}");
    let p0 = &ppl_no_id["people"][0];
    assert_eq!(
        p0["sessionsInRange"], 1,
        "only 1 session in [start, end]: {ppl_no_id}"
    );
    assert_eq!(p0["totalSessions"], 3, "3 total kept sessions: {ppl_no_id}");
    assert!(
        p0.get("identifiedUserLabel").is_none(),
        "label leaked: {p0}"
    );

    // Searching by user label without identity permission is refused (400).
    let (st_search_refused, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/product-analytics/people",
        &h_a_no_id,
        Some(json!({"rumApplicationId": APP_A, "startTime": start_iso, "endTime": end_iso, "search": "alice"})),
    )
    .await?;
    assert_eq!(st_search_refused, StatusCode::BAD_REQUEST);

    // Per-app identity: u_id_label_a sees label on APP_A, NOT on APP_B!
    let (st, body_id_a) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/product-analytics/people",
        &h_id_a,
        Some(json!({"rumApplicationId": APP_A, "startTime": start_iso, "endTime": end_iso, "search": "alice"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body_id_a}");
    let ppl_id_a: Value = serde_json::from_str(&body_id_a)?;
    assert_eq!(ppl_id_a["includesLabels"], true, "{ppl_id_a}");
    assert_eq!(
        ppl_id_a["people"][0]["identifiedUserLabel"], "alice@example.com",
        "{ppl_id_a}"
    );

    let (st, body_id_b) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/product-analytics/people",
        &h_id_a,
        Some(json!({"rumApplicationId": APP_B, "startTime": start_iso, "endTime": end_iso})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body_id_b}");
    let ppl_id_b: Value = serde_json::from_str(&body_id_b)?;
    assert_eq!(
        ppl_id_b["includesLabels"], false,
        "identity grant on LABEL_A must not leak APP_B label: {ppl_id_b}"
    );
    assert!(
        ppl_id_b["people"][0].get("identifiedUserLabel").is_none(),
        "{ppl_id_b}"
    );

    // Label block on identity suppresses label on APP_A even with project-wide identity grant.
    let (st, body_blk) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/product-analytics/person",
        &h_id_blk_a,
        Some(json!({"rumApplicationId": APP_A, "personKey": format!("u:{alice_key}")})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body_blk}");
    let person_blk: Value = serde_json::from_str(&body_blk)?;
    assert_eq!(person_blk["includesLabels"], false, "{person_blk}");
    assert!(
        person_blk["person"].get("identifiedUserLabel").is_none(),
        "{person_blk}"
    );

    // 5. Session Replay Growth plan gate when BILLING_ENABLED=true.
    for (plan, unpaid, expected_status) in [
        (Some(PlanType::Free), false, StatusCode::PAYMENT_REQUIRED),
        (Some(PlanType::Growth), true, StatusCode::PAYMENT_REQUIRED),
        (None, false, StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        resolver.add_project(ProjectAuthState {
            project_id: TEST_TENANT_ID.to_string(),
            is_blocked: false,
            current_plan: plan,
            is_subscription_unpaid: unpaid,
            requires_sso: false,
        });
        let (st_plan, body_plan) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/product-analytics/summary",
            &h_a_no_id,
            Some(json!({"rumApplicationId": APP_A, "startTime": start_iso, "endTime": end_iso})),
        )
        .await?;
        assert_eq!(
            st_plan, expected_status,
            "plan={plan:?} unpaid={unpaid}: {body_plan}"
        );
    }

    Ok(())
}

// ============================================================================
// #16100 (DA-05): TelemetryException Write RBAC on Merge / Unmerge / Merge-Split
// ============================================================================

async fn seed_exception(
    pool: &PgPool,
    id: &str,
    service_id: &str,
    fingerprint: &str,
    split_from_id: Option<&str>,
) -> TestResult {
    let mut conn = pool.acquire().await?;
    sqlx::query("SET session_replication_role = replica")
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        r#"INSERT INTO "TelemetryException"
           ("_id", "createdAt", "updatedAt", "version", "projectId", "primaryEntityId",
            "primaryEntityType", "fingerprint", "exceptionType", "message", "occuranceCount",
            "firstSeenAt", "lastSeenAt", "splitFromTelemetryExceptionId")
           VALUES ($1::uuid, NOW(), NOW(), 1, $2::uuid, $3::uuid, 'Service', $4,
                   'RuntimeError', 'boom', 5, NOW() - INTERVAL '1 hour', NOW(), $5::uuid)"#,
    )
    .bind(id)
    .bind(TEST_TENANT_ID)
    .bind(service_id)
    .bind(fingerprint)
    .bind(split_from_id)
    .execute(&mut *conn)
    .await?;
    sqlx::query("RESET session_replication_role")
        .execute(&mut *conn)
        .await?;
    Ok(())
}

#[tokio::test]
async fn da05_exception_merge_unmerge_merge_split_enforce_write_rbac_labels_and_blocks(
) -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch_client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed_labeled_project_resources(&pool, TEST_TENANT_ID).await?;

    let exc_a1 = Uuid::new_v4().to_string();
    let exc_a2 = Uuid::new_v4().to_string();
    let exc_a_split = Uuid::new_v4().to_string();
    let exc_b1 = Uuid::new_v4().to_string();
    let exc_b2 = Uuid::new_v4().to_string();
    let exc_b_split = Uuid::new_v4().to_string();

    seed_exception(&pool, &exc_a1, SVC_A, "fp-a-1", None).await?;
    seed_exception(&pool, &exc_a2, SVC_A, "fp-a-2", None).await?;
    seed_exception(&pool, &exc_a_split, SVC_A, "fp-a-split", Some(&exc_a1)).await?;
    seed_exception(&pool, &exc_b1, SVC_B, "fp-b-1", None).await?;
    seed_exception(&pool, &exc_b2, SVC_B, "fp-b-2", None).await?;
    seed_exception(&pool, &exc_b_split, SVC_B, "fp-b-split", Some(&exc_b1)).await?;

    let resolver = Arc::new(InMemoryAuthResolver::new(concat!(
        "da05-", "jwt-", "secret"
    )));
    resolver.add_project(ProjectAuthState {
        project_id: TEST_TENANT_ID.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });

    // 1. ProjectMember (has Read, NOT Edit on TelemetryException).
    let u_member = add_user(
        &resolver,
        TEST_TENANT_ID,
        "11110000-0000-4000-8000-000000000201",
        vec![perm("ProjectMember", &[], false)],
    )?;
    // 2. Read project-wide + Edit scoped to LABEL_A ONLY.
    let u_edit_a = add_user(
        &resolver,
        TEST_TENANT_ID,
        "11110000-0000-4000-8000-000000000202",
        vec![
            perm("ReadTelemetryException", &[], false),
            perm("EditTelemetryException", &[LABEL_A], false),
        ],
    )?;
    // 3. Read + Edit project-wide, with table-wide BLOCK on EditTelemetryException.
    let u_blocked_all = add_user(
        &resolver,
        TEST_TENANT_ID,
        "11110000-0000-4000-8000-000000000203",
        vec![
            perm("ReadTelemetryException", &[], false),
            perm("EditTelemetryException", &[], false),
            perm("EditTelemetryException", &[], true),
        ],
    )?;
    // 4. Read + Edit project-wide, with LABEL_B BLOCK on EditTelemetryException.
    let u_blocked_b = add_user(
        &resolver,
        TEST_TENANT_ID,
        "11110000-0000-4000-8000-000000000204",
        vec![
            perm("ReadTelemetryException", &[], false),
            perm("EditTelemetryException", &[], false),
            perm("EditTelemetryException", &[LABEL_B], true),
        ],
    )?;
    // 5. Read-only project API key carrying ProjectOwner.
    let ro_api_key = Uuid::new_v4();
    resolver.add_project_api_key(
        ro_api_key,
        TEST_TENANT_ID,
        "ro-key-1",
        "Read-Only Key",
        UserTenantAccessPermission {
            permissions: vec![perm("ProjectOwner", &[], false)],
            is_sso_sign_in_awaited: false,
        },
        true,
    );
    let ro_key_str = ro_api_key.to_string();

    let router = build_live_router(ch_client, resolver.clone(), pool.clone(), false);
    let h_member = [
        ("authorization", u_member.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];
    let h_edit_a = [
        ("authorization", u_edit_a.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];
    let h_blk_all = [
        ("authorization", u_blocked_all.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];
    let h_blk_b = [
        ("authorization", u_blocked_b.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];
    let h_ro_key = [
        ("apikey", ro_key_str.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];

    // A. ProjectMember, table-wide blocked editor, and read-only owner key are ALL refused on SVC_A.
    for hdrs in [&h_member, &h_blk_all, &h_ro_key] {
        let (st_m, body_m) = send_json(
            &router,
            Method::POST,
            &format!("/telemetry-exception/merge/{exc_a1}"),
            hdrs,
            Some(json!({"mergedTelemetryExceptionIds": [exc_a2]})),
        )
        .await?;
        assert_eq!(
            st_m,
            StatusCode::UNPROCESSABLE_ENTITY,
            "merge must refuse: {body_m}"
        );

        let (st_u, body_u) = send_json(
            &router,
            Method::POST,
            &format!("/telemetry-exception/unmerge/{exc_a2}"),
            hdrs,
            Some(json!({})),
        )
        .await?;
        assert_eq!(
            st_u,
            StatusCode::UNPROCESSABLE_ENTITY,
            "unmerge must refuse: {body_u}"
        );

        let (st_ms, body_ms) = send_json(
            &router,
            Method::POST,
            &format!("/telemetry-exception/merge-split/{exc_a_split}"),
            hdrs,
            Some(json!({})),
        )
        .await?;
        assert_eq!(
            st_ms,
            StatusCode::UNPROCESSABLE_ENTITY,
            "merge-split must refuse: {body_ms}"
        );
    }

    // B. Caller with Read(all) + Edit(LABEL_A) is REFUSED on SVC_B & cross-scope, SUCCEEDS on SVC_A!
    for hdrs in [&h_edit_a, &h_blk_b] {
        let (st_b, body_b) = send_json(
            &router,
            Method::POST,
            &format!("/telemetry-exception/merge/{exc_b1}"),
            hdrs,
            Some(json!({"mergedTelemetryExceptionIds": [exc_b2]})),
        )
        .await?;
        assert_eq!(
            st_b,
            StatusCode::UNPROCESSABLE_ENTITY,
            "SVC_B merge must refuse: {body_b}"
        );

        let (st_cross, body_cross) = send_json(
            &router,
            Method::POST,
            &format!("/telemetry-exception/merge/{exc_a1}"),
            hdrs,
            Some(json!({"mergedTelemetryExceptionIds": [exc_b1]})),
        )
        .await?;
        assert_eq!(
            st_cross,
            StatusCode::UNPROCESSABLE_ENTITY,
            "cross-scope merge must refuse: {body_cross}"
        );

        let (st_bs, body_bs) = send_json(
            &router,
            Method::POST,
            &format!("/telemetry-exception/merge-split/{exc_b_split}"),
            hdrs,
            Some(json!({})),
        )
        .await?;
        assert_eq!(
            st_bs,
            StatusCode::UNPROCESSABLE_ENTITY,
            "SVC_B merge-split must refuse: {body_bs}"
        );
    }

    // Verify SVC_B rows remain completely untouched in Postgres!
    let b2_merged: Option<String> = sqlx::query_scalar(
        r#"SELECT "mergedIntoTelemetryExceptionId"::text FROM "TelemetryException" WHERE "_id" = $1::uuid"#,
    )
    .bind(&exc_b2)
    .fetch_one(&pool)
    .await?;
    assert_eq!(b2_merged, None, "SVC_B row must not be mutated");

    // C. Caller with Edit(LABEL_A) succeeds on SVC_A merge, unmerge, and merge-split!
    let (st_ok_m, body_ok_m) = send_json(
        &router,
        Method::POST,
        &format!("/telemetry-exception/merge/{exc_a1}"),
        &h_edit_a,
        Some(json!({"mergedTelemetryExceptionIds": [exc_a2]})),
    )
    .await?;
    assert_eq!(
        st_ok_m,
        StatusCode::OK,
        "SVC_A merge should succeed: {body_ok_m}"
    );

    let (st_ok_u, body_ok_u) = send_json(
        &router,
        Method::POST,
        &format!("/telemetry-exception/unmerge/{exc_a2}"),
        &h_blk_b,
        Some(json!({})),
    )
    .await?;
    assert_eq!(
        st_ok_u,
        StatusCode::OK,
        "SVC_A unmerge should succeed for LABEL_B-blocked editor: {body_ok_u}"
    );

    let (st_ok_ms, body_ok_ms) = send_json(
        &router,
        Method::POST,
        &format!("/telemetry-exception/merge-split/{exc_a_split}"),
        &h_edit_a,
        Some(json!({})),
    )
    .await?;
    assert_eq!(
        st_ok_ms,
        StatusCode::OK,
        "SVC_A merge-split should succeed: {body_ok_ms}"
    );

    // Confirm real Postgres mutation happened on SVC_A split row.
    let split_merged_into: Option<String> = sqlx::query_scalar(
        r#"SELECT "mergedIntoTelemetryExceptionId"::text FROM "TelemetryException" WHERE "_id" = $1::uuid"#,
    )
    .bind(&exc_a_split)
    .fetch_one(&pool)
    .await?;
    assert_eq!(split_merged_into.as_deref(), Some(exc_a1.as_str()));

    // Additional coverage: unmerge with formerFingerprintOfId child + remaining merged member,
    // not-merged idempotent outcome, formerFingerprint direct unmerge 400, merge validation errors,
    // dashboard-summary, ingest-status with PG RumApplication, reads::count_rows_as, metric_baseline,
    // and cloud_cost::rules::{read_environments, read_apps, read_facts} + platforms::read_platform_lists.
    let exc_surv = Uuid::new_v4().to_string();
    let exc_child = Uuid::new_v4().to_string();
    let exc_former = Uuid::new_v4().to_string();
    let exc_remain = Uuid::new_v4().to_string();
    for (eid, fp, merged_into, former_of, cnt, first_rel, last_rel) in [
        (
            &exc_surv,
            "fp-surv",
            None,
            None,
            10i64,
            Some("1.0"),
            Some("2.0"),
        ),
        (
            &exc_child,
            "fp-child",
            Some(&exc_surv),
            None,
            3i64,
            Some("1.1"),
            Some("1.9"),
        ),
        (
            &exc_former,
            "fp-former",
            Some(&exc_surv),
            Some(&exc_child),
            2i64,
            Some("0.9"),
            Some("2.1"),
        ),
        (
            &exc_remain,
            "fp-rem",
            Some(&exc_surv),
            None,
            4i64,
            Some("0.8"),
            Some("2.5"),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "TelemetryException"
                ("_id", "createdAt", "updatedAt", "version", "projectId", "primaryEntityId",
                 "fingerprint", "message", "exceptionType", "occuranceCount",
                 "firstSeenAt", "lastSeenAt", "firstSeenInRelease", "lastSeenInRelease",
                 "mergedIntoTelemetryExceptionId", "formerFingerprintOfTelemetryExceptionId")
               VALUES ($1::uuid, NOW(), NOW(), 1, $2::uuid, $3::uuid, $4, 'msg', 'Err', $5,
                       NOW() - INTERVAL '2 hours', NOW() - INTERVAL '1 hour', $6, $7,
                       $8::uuid, $9::uuid)"#,
        )
        .bind(eid)
        .bind(TEST_TENANT_ID)
        .bind(SVC_A)
        .bind(fp)
        .bind(cnt)
        .bind(first_rel)
        .bind(last_rel)
        .bind(merged_into)
        .bind(former_of)
        .execute(&pool)
        .await?;
    }

    // Direct unmerge of former fingerprint row -> 400
    let (st_fp_u, _) = send_json(
        &router,
        Method::POST,
        &format!("/telemetry-exception/unmerge/{exc_former}"),
        &h_edit_a,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_fp_u, StatusCode::BAD_REQUEST);

    // Unmerge of child with formerFingerprintOfId + remaining merged member -> 200
    let (st_ch_u, body_ch_u) = send_json(
        &router,
        Method::POST,
        &format!("/telemetry-exception/unmerge/{exc_child}"),
        &h_edit_a,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_ch_u, StatusCode::OK, "unmerge child: {body_ch_u}");

    // Unmerging already-unmerged row -> 200 not-merged
    let (st_nm_u, body_nm_u) = send_json(
        &router,
        Method::POST,
        &format!("/telemetry-exception/unmerge/{exc_child}"),
        &h_edit_a,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_nm_u, StatusCode::OK, "not-merged: {body_nm_u}");
    assert!(body_nm_u.contains("not-merged"));

    // Merge validation errors (empty mergedExceptionIds, bad UUID) & dashboard-summary
    let (st_me, _) = send_json(
        &router,
        Method::POST,
        &format!("/telemetry-exception/merge/{exc_surv}"),
        &h_edit_a,
        Some(json!({ "mergedExceptionIds": [] })),
    )
    .await?;
    assert_eq!(st_me, StatusCode::BAD_REQUEST);
    let (st_ds, body_ds) = send_json(
        &router,
        Method::POST,
        "/telemetry-exception/dashboard-summary",
        &h_edit_a,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_ds, StatusCode::OK, "dashboard-summary: {body_ds}");

    // RUM ingest-status against live PG RumApplication & Project + missing app 400
    let h_owner = add_user(
        &resolver,
        TEST_TENANT_ID,
        &Uuid::new_v4().to_string(),
        vec![perm("ProjectOwner", &[], false)],
    )?;
    let owner_hdrs = vec![
        ("authorization", h_owner.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];
    let (st_is, body_is) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/ingest-status",
        &owner_hdrs,
        Some(json!({ "rumApplicationId": APP_A })),
    )
    .await?;
    assert_eq!(st_is, StatusCode::OK, "ingest-status: {body_is}");
    let (st_is_miss, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/ingest-status",
        &owner_hdrs,
        Some(json!({ "rumApplicationId": APP_MISSING })),
    )
    .await?;
    assert_eq!(st_is_miss, StatusCode::BAD_REQUEST);

    // reads::count_rows_as (unknown table error + LogItemV3 + SecurityEventItemV1 missing watchlist)
    let root_props = ou_db_pg::InteractionProps {
        is_root: true,
        tenant_id: Some(TEST_TENANT_ID.to_string()),
        ..ou_db_pg::InteractionProps::default()
    };
    let mock_ch = MockClickHouse::start(|_| (200, r#"{"count":3,"sampleCount":10,"mean":50.0,"stddev":1.5,"median":50.0,"p95":52.0,"totalSamples":10,"oldestDay":"2026-05-01","rowDay":"2026-05-01","hourOfWeek":0,"minObserved":48.0,"maxObserved":52.0}"#.to_string()))
        .await?;
    let ch_client = ClickHouseClient::new(ou_db_ch::ClickHouseConfig::new(mock_ch.url.clone()))?;
    assert!(ou_analytics_api::reads::count_rows_as(
        &ch_client,
        &pool,
        &root_props,
        "NonExistentTable",
        serde_json::Map::new(),
        true,
    )
    .await
    .is_err());
    let cnt_logs = ou_analytics_api::reads::count_rows_as(
        &ch_client,
        &pool,
        &root_props,
        "LogItemV3",
        serde_json::Map::new(),
        false,
    )
    .await;
    assert!(cnt_logs.is_ok());
    let mut wl_query = serde_json::Map::new();
    wl_query.insert(
        "attributes".to_string(),
        json!({ "source.ip": { "_type": "OnWatchlist", "value": "missing-wl-name" } }),
    );
    let wl_err = ou_analytics_api::reads::count_rows_as(
        &ch_client,
        &pool,
        &root_props,
        "SecurityEventItemV1",
        wl_query,
        true,
    )
    .await;
    assert!(matches!(
        wl_err,
        Err(ou_analytics_api::reads::CountAsError::MissingWatchlists(_))
    ));

    // metric_baseline::hour_baseline + coverage + HourBaseline::band
    let metric_of = ou_analytics_api::metric_baseline::MetricOf {
        project_id: TEST_TENANT_ID,
        metric: "cpu.usage",
        entity_id: Some(SVC_A),
    };
    let _ = ou_analytics_api::metric_baseline::hour_baseline(&ch_client, metric_of, Utc::now(), 14)
        .await;
    let _ = ou_analytics_api::metric_baseline::coverage(&ch_client, metric_of).await;
    let b_flat = ou_analytics_api::metric_baseline::HourBaseline {
        sample_count: 10.0,
        mean: 50.0,
        stddev: 0.0,
        median: 50.0,
        p95: 50.0,
        is_reliable: true,
        left_flat_history: true,
    };
    assert!(b_flat.band(2.0).is_some());
    let b_nan = ou_analytics_api::metric_baseline::HourBaseline {
        stddev: f64::NAN,
        ..b_flat.clone()
    };
    assert!(b_nan.band(2.0).is_none());
    let b_still = ou_analytics_api::metric_baseline::HourBaseline {
        left_flat_history: false,
        ..b_flat
    };
    assert!(b_still.band(2.0).is_none());

    // cloud_cost::rules live PG helpers + cloud_cost::platforms::read_platform_lists
    let project_uuid = Uuid::parse_str(TEST_TENANT_ID)?;
    let _ = ou_analytics_api::cloud_cost::rules::read_environments(&pool, project_uuid).await?;
    let _ = ou_analytics_api::cloud_cost::rules::read_apps(&pool, project_uuid, &[]).await?;
    let _ = ou_analytics_api::cloud_cost::rules::read_apps(
        &pool,
        project_uuid,
        &[Uuid::new_v4().to_string()],
    )
    .await?;
    let _ = ou_analytics_api::cloud_cost::platforms::read_platform_lists(
        &pool,
        TEST_TENANT_ID,
        &root_props,
    )
    .await?;

    Ok(())
}

#[tokio::test]
async fn live_pg_replay_exceptions_metadata_cloud_cost_and_audit_log_cover_all_branches(
) -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed_labeled_project_resources(&pool, TEST_TENANT_ID).await?;

    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let ch_client = ClickHouseClient::new(ou_db_ch::ClickHouseConfig::new(mock.url.clone()))?;

    let resolver = Arc::new(InMemoryAuthResolver::new("live-pg-batch-c-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: TEST_TENANT_ID.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: false,
        requires_sso: false,
    });

    let owner_uid = "99990000-1111-4000-8000-000000000001";
    let owned_uid = "99990000-1111-4000-8000-000000000002";
    let unpriv_uid = "99990000-1111-4000-8000-000000000003";
    let owner_bearer = add_user(
        &resolver,
        TEST_TENANT_ID,
        owner_uid,
        vec![perm("ProjectOwner", &[], false)],
    )?;
    let owned_bearer = add_user(
        &resolver,
        TEST_TENANT_ID,
        owned_uid,
        vec![
            perm("ReadRumSessionReplay", &[], false),
            UserPermission::allow("ReadRumSessionReplayPayload")
                .with_scope(ou_db_pg::PermissionScope::Owned),
        ],
    )?;
    let unpriv_bearer = add_user(
        &resolver,
        TEST_TENANT_ID,
        unpriv_uid,
        vec![perm("ReadRumSessionReplay", &[], false)],
    )?;

    let master_key = Uuid::new_v4();
    let master_key_str = master_key.to_string();
    resolver.set_master_api_key(master_key, Some(owner_uid.to_string()));
    let router = build_live_router(ch_client.clone(), resolver, pool.clone(), false);
    let user_hdrs = [
        ("authorization", owner_bearer.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];
    let owned_hdrs = [
        ("authorization", owned_bearer.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];
    let unpriv_hdrs = [
        ("authorization", unpriv_bearer.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];
    let root_hdrs = [
        ("apikey", master_key_str.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];

    let ndjson = |rows: &[Value]| -> String {
        rows.iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    };

    // Seed PG records: RumApplicationOwnerUser, TelemetryException merge/split cluster,
    // MetricType catalog entries, CloudAccount + CloudAccountLabel + CloudResource + CloudResourceLabel + CloudApp, Monitor
    let project_uuid = Uuid::parse_str(TEST_TENANT_ID)?;
    let exc_surv = Uuid::new_v4();
    let exc_child = Uuid::new_v4();
    let exc_split = Uuid::new_v4();
    let exc_third = Uuid::new_v4();
    let cloud_acct = Uuid::new_v4();
    let cloud_env = Uuid::new_v4();
    let cloud_app = Uuid::new_v4();
    let mon_id = Uuid::new_v4();
    {
        let mut conn = pool.acquire().await?;
        sqlx::query("SET session_replication_role = replica")
            .execute(&mut *conn)
            .await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "createdAt", "updatedAt", "version", "email", "name", "slug", "isEmailVerified", "isMasterAdmin", "isBlocked", "isDisabled")
               VALUES ($1::uuid, NOW(), NOW(), 1, 'owner@example.com', 'Owner', 'owner-user', true, false, false, false)
               ON CONFLICT ("_id") DO NOTHING"#,
        )
        .bind(owner_uid)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            r#"INSERT INTO "RumApplicationOwnerUser" ("_id", "createdAt", "updatedAt", "version", "projectId", "rumApplicationId", "userId", "isOwnerNotified")
               VALUES ($1, NOW(), NOW(), 1, $2, $3::uuid, $4::uuid, false)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_uuid)
        .bind(APP_A)
        .bind(owned_uid)
        .execute(&mut *conn)
        .await?;

        // TelemetryException cluster: exc_surv (older), exc_child (merged into exc_surv),
        // exc_split (split from exc_surv, newer), exc_third (similar message)
        for (id, fp, merged_into, split_from, msg, offset_hrs) in [
            (
                exc_surv,
                "fp-surv",
                None,
                None,
                "TypeError: cannot read property foo",
                5i64,
            ),
            (
                exc_child,
                "fp-child",
                Some(exc_surv),
                None,
                "TypeError: cannot read property bar",
                4i64,
            ),
            (
                exc_split,
                "fp-split",
                None,
                Some(exc_surv),
                "TypeError: cannot read property baz",
                1i64,
            ),
            (
                exc_third,
                "fp-third",
                None,
                None,
                "TypeError: cannot read property foo",
                2i64,
            ),
        ] {
            sqlx::query(
                r#"INSERT INTO "TelemetryException"
                   ("_id", "createdAt", "updatedAt", "version", "projectId", "primaryEntityId", "primaryEntityType",
                    "fingerprint", "exceptionType", "message", "firstSeenAt", "lastSeenAt", "occuranceCount",
                    "mergedIntoTelemetryExceptionId", "splitFromTelemetryExceptionId")
                   VALUES ($1, NOW(), NOW(), 1, $2, $3::uuid, 'Service', $4, 'TypeError', $5,
                           NOW() - ($6 || ' hours')::interval, NOW(), 10, $7, $8)"#,
            )
            .bind(id)
            .bind(project_uuid)
            .bind(SVC_A)
            .bind(fp)
            .bind(msg)
            .bind(offset_hrs.to_string())
            .bind(merged_into)
            .bind(split_from)
            .execute(&mut *conn)
            .await?;
        }

        // MetricType catalog entries
        for (name, desc, unit, mono) in [
            ("http.server.duration", "Request latency", "ms", false),
            ("pg.only.counter", "PG-only monotonic", "1", true),
            ("pg.only.gauge", "PG-only gauge", "By", false),
        ] {
            sqlx::query(
                r#"INSERT INTO "MetricType" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "description", "unit", "isMonotonic")
                   VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, $6)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_uuid)
            .bind(name)
            .bind(desc)
            .bind(unit)
            .bind(mono)
            .execute(&mut *conn)
            .await?;
        }

        // CloudAccount, CloudAccountLabel, CloudResource (EB environment), CloudResourceLabel, CloudApp
        sqlx::query(
            r#"INSERT INTO "CloudAccount" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "provider", "accountId", "environment", "aiRemediationMode", "isAiInvestigationEnabled", "isAiLogReadEnabled")
               VALUES ($1, NOW(), NOW(), 1, $2, 'AWS Prod', 'aws', '123456789012', 'production', 'off', false, false)"#,
        )
        .bind(cloud_acct)
        .bind(project_uuid)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudAccountLabel" ("cloudAccountId", "labelId") VALUES ($1, $2::uuid)"#,
        )
        .bind(cloud_acct)
        .bind(LABEL_A)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudResource" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "cloudResourceKind", "resourceIdentifier", "isArchived", "cloudProvider", "providerResourceId", "cloudPlatform", "cloudAccountId", "cloudRegion")
               VALUES ($1, NOW(), NOW(), 1, $2, 'eb-prod', 'eb-prod', 'environment', 'arn:aws:eb:prod', false, 'aws', 'arn:aws:eb:prod', 'aws-elastic-beanstalk', '123456789012', 'us-east-1')"#,
        )
        .bind(cloud_env)
        .bind(project_uuid)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudResourceLabel" ("cloudResourceId", "labelId") VALUES ($1, $2::uuid)"#,
        )
        .bind(cloud_env)
        .bind(LABEL_A)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudApp" ("_id", "createdAt", "updatedAt", "version", "projectId", "cloudResourceId", "name", "appKey", "groupName", "lastSeenAt")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, 'web-app', 'eb-web-app', 'core', NOW())"#,
        )
        .bind(cloud_app)
        .bind(project_uuid)
        .bind(cloud_env)
        .execute(&mut *conn)
        .await?;

        // Monitor for audit_log_access live PG reads
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId",
               "disableActiveMonitoring", "disableActiveMonitoringBecauseOfManualIncident", "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
               "isArchived", "isOwnerNotifiedOfResourceCreation", "keepMonitoringDuringIncidents", "keepResponseContent")
               VALUES ($1, NOW(), NOW(), 1, $2, 'API Health', 'api-health', 'API', $3, false, false, false, false, false, false, false)"#,
        )
        .bind(mon_id)
        .bind(project_uuid)
        .bind(Uuid::new_v4())
        .execute(&mut *conn)
        .await?;
        sqlx::query("RESET session_replication_role")
            .execute(&mut *conn)
            .await?;
    }

    // 1. Session Replay manifest (inserts RumSessionReplayView + isRefresh reuse) + heartbeat + views + for-exception
    mock.set_responder({
        move |req| {
            if req.contains("RumSessionChunkV1") {
                (
                    200,
                    ndjson(&[json!({
                        "tabId": "tab-1",
                        "chunkIndex": 0,
                        "chunkStartTime": "2026-06-01 00:00:00.000",
                        "chunkEndTime": "2026-06-01 00:00:10.000",
                        "startOffsetMs": 0,
                        "endOffsetMs": 10_000,
                        "eventCount": 12,
                        "payloadBytes": 512,
                        "hasFullSnapshot": true,
                        "url": "/checkout",
                        "routes": ["/checkout"],
                        "errorCount": 0,
                        "rageClickCount": 0,
                        "deadClickCount": 0,
                        "errorClickCount": 0,
                        "refreshRageCount": 0,
                        "customSignalFrustrationCount": 0
                    })]),
                )
            } else {
                (
                    200,
                    ndjson(&[json!({
                        "sessionId": "sess-pg-1",
                        "sRumApplicationId": APP_A,
                        "sStartTime": "2026-06-01 00:00:00.000",
                        "sEndTime": "2026-06-01 00:01:00.000",
                        "sDurationMs": 60_000,
                        "sIsFinalized": true,
                        "sChunkCount": 1,
                        "sMaxChunkIndex": 0,
                        "sEventCount": 12,
                        "sPayloadBytes": 512,
                        "sEntryUrl": "/checkout"
                    })]),
                )
            }
        }
    });
    let (st_m1, body_m1) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/manifest",
        &user_hdrs,
        Some(json!({
            "rumApplicationId": APP_A,
            "sessionId": "sess-pg-1",
            "accessReason": "Investigating checkout timeout",
            "linkedExceptionFingerprint": "fp-surv"
        })),
    )
    .await?;
    assert_eq!(st_m1, StatusCode::OK, "manifest 1: {body_m1}");
    let m1_json: Value = serde_json::from_str(&body_m1)?;
    let view_id = m1_json["viewId"]
        .as_str()
        .ok_or("manifest must return viewId when PG is attached")?
        .to_string();

    // Refresh reuses the existing RumSessionReplayView row
    let (st_m2, body_m2) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/manifest",
        &user_hdrs,
        Some(json!({
            "rumApplicationId": APP_A,
            "sessionId": "sess-pg-1",
            "isRefresh": true,
            "viewId": view_id
        })),
    )
    .await?;
    assert_eq!(st_m2, StatusCode::OK);
    let m2_json: Value = serde_json::from_str(&body_m2)?;
    assert_eq!(m2_json["viewId"].as_str(), Some(view_id.as_str()));

    // Heartbeat: user update, root update, 404 unknown view, 403 unpriv, 400 non-numeric
    let (st_hb1, body_hb1) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/heartbeat",
        &user_hdrs,
        Some(json!({ "viewId": view_id, "secondsWatched": 30 })),
    )
    .await?;
    assert_eq!(st_hb1, StatusCode::OK, "hb user: {body_hb1}");
    let (st_hb2, body_hb2) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/heartbeat",
        &root_hdrs,
        Some(json!({ "viewId": view_id, "secondsWatched": 60 })),
    )
    .await?;
    assert_eq!(st_hb2, StatusCode::OK, "hb root: {body_hb2}");
    let (st_hb_404, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/heartbeat",
        &user_hdrs,
        Some(json!({ "viewId": Uuid::new_v4().to_string(), "secondsWatched": 15 })),
    )
    .await?;
    assert_eq!(st_hb_404, StatusCode::NOT_FOUND);
    let (st_hb_403, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/heartbeat",
        &unpriv_hdrs,
        Some(json!({ "viewId": view_id, "secondsWatched": 15 })),
    )
    .await?;
    assert_eq!(st_hb_403, StatusCode::UNPROCESSABLE_ENTITY);
    let (st_hb_400, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/heartbeat",
        &user_hdrs,
        Some(json!({ "viewId": view_id, "secondsWatched": "bad" })),
    )
    .await?;
    assert_eq!(st_hb_400, StatusCode::BAD_REQUEST);

    // Views audit log read & for-exception (with and without primaryEntityId -> expands merged fingerprints in PG)
    let (st_views, body_views) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/views",
        &user_hdrs,
        Some(json!({ "rumApplicationId": APP_A, "sessionId": "sess-pg-1" })),
    )
    .await?;
    assert_eq!(st_views, StatusCode::OK, "views: {body_views}");
    for payload in [
        json!({ "fingerprint": "fp-surv", "primaryEntityId": SVC_A }),
        json!({ "fingerprint": "fp-child" }),
    ] {
        let (st_fe, body_fe) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/for-exception",
            &user_hdrs,
            Some(payload),
        )
        .await?;
        assert_eq!(st_fe, StatusCode::OK, "for-exception: {body_fe}");
    }

    // 2. Product Analytics PermissionScope::Owned owner check via RumApplicationOwnerUser
    let (st_owned_pa, body_owned_pa) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/product-analytics/people",
        &owned_hdrs,
        Some(json!({
            "rumApplicationId": APP_A,
            "startTime": (Utc::now() - Duration::hours(2)).to_rfc3339(),
            "endTime": Utc::now().to_rfc3339()
        })),
    )
    .await?;
    assert_eq!(st_owned_pa, StatusCode::OK, "owned pa: {body_owned_pa}");

    // 3. TelemetryExceptionAPI live PG routes: list-stats, by-fingerprints, group-fingerprints, similar, merge-split
    let start_iso = (Utc::now() - Duration::hours(6)).to_rfc3339();
    let end_iso = Utc::now().to_rfc3339();
    // list-stats: mock CH returns bucketCounts map too
    mock.set_responder({
        move |_| {
            (
                200,
                ndjson(&[json!({
                    "fingerprint": "fp-surv",
                    "bucketCounts": { "0": 3, "1": 4, "bad": 1 },
                    "bucketIndex": 0,
                    "cnt": 5,
                    "totalCount": 7
                })]),
            )
        }
    });
    // list-stats: empty, non-existent, valid readable + merged, bad endTime <= startTime, invalid UUID, too-long timestamp
    for (payload, expected) in [
        (
            json!({ "telemetryExceptionIds": [], "startTime": start_iso, "endTime": end_iso }),
            StatusCode::OK,
        ),
        (
            json!({ "telemetryExceptionIds": [Uuid::new_v4().to_string()], "startTime": start_iso, "endTime": end_iso }),
            StatusCode::OK,
        ),
        (
            json!({ "telemetryExceptionIds": [exc_surv.to_string()], "startTime": start_iso, "endTime": end_iso }),
            StatusCode::OK,
        ),
        (
            json!({ "telemetryExceptionIds": [exc_surv.to_string()], "startTime": end_iso, "endTime": start_iso }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "telemetryExceptionIds": ["not-a-uuid"], "startTime": start_iso, "endTime": end_iso }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "telemetryExceptionIds": [exc_surv.to_string()], "startTime": "x".repeat(70), "endTime": end_iso }),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (st, b) = send_json(
            &router,
            Method::POST,
            "/telemetry-exception/list-stats",
            &user_hdrs,
            Some(payload),
        )
        .await?;
        assert_eq!(st, expected, "list-stats: {b}");
    }

    let (st_bf, _) = send_json(
        &router,
        Method::POST,
        "/telemetry-exception/by-fingerprints",
        &user_hdrs,
        Some(json!({ "fingerprints": ["fp-surv", "fp-child"] })),
    )
    .await?;
    assert_eq!(st_bf, StatusCode::OK);
    let (st_gf, _) = send_json(
        &router,
        Method::POST,
        "/telemetry-exception/group-fingerprints",
        &user_hdrs,
        Some(json!({ "telemetryExceptionIds": [exc_surv.to_string()] })),
    )
    .await?;
    assert_eq!(st_gf, StatusCode::OK);
    let (st_sim, _) = send_json(
        &router,
        Method::POST,
        &format!("/telemetry-exception/similar/{exc_surv}"),
        &user_hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_sim, StatusCode::OK);

    // merge-split: first merges exc_split into exc_surv; second call hits already-merged branch!
    let (st_ms1, b_ms1) = send_json(
        &router,
        Method::POST,
        &format!("/telemetry-exception/merge-split/{exc_split}"),
        &user_hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_ms1, StatusCode::OK, "merge-split 1: {b_ms1}");
    let (st_ms2, b_ms2) = send_json(
        &router,
        Method::POST,
        &format!("/telemetry-exception/merge-split/{exc_split}"),
        &user_hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_ms2, StatusCode::OK, "merge-split 2: {b_ms2}");
    // unmerge exc_surv (not merged -> not-merged), and unmerge exc_child (live PG unmerge without own_seen!)
    let (st_um_nm, _) = send_json(
        &router,
        Method::POST,
        &format!("/telemetry-exception/unmerge/{exc_surv}"),
        &user_hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_um_nm, StatusCode::OK);
    let (st_um_ok, b_um_ok) = send_json(
        &router,
        Method::POST,
        &format!("/telemetry-exception/unmerge/{exc_child}"),
        &user_hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_um_ok, StatusCode::OK, "unmerge child: {b_um_ok}");

    // merge-split when splitFrom was merged into a third survivor (redirect path) AND split is older than survivor
    let exc_redirect_split = Uuid::new_v4();
    let exc_redirect_mid = Uuid::new_v4();
    let exc_redirect_top = Uuid::new_v4();
    {
        let mut conn = pool.acquire().await?;
        sqlx::query("SET session_replication_role = replica")
            .execute(&mut *conn)
            .await?;
        for (id, fp, merged_into, split_from, offset_hrs) in [
            (exc_redirect_top, "fp-r-top", None, None, 2i64),
            (
                exc_redirect_mid,
                "fp-r-mid",
                Some(exc_redirect_top),
                None,
                3i64,
            ),
            (
                exc_redirect_split,
                "fp-r-split",
                None,
                Some(exc_redirect_mid),
                10i64,
            ),
        ] {
            sqlx::query(
                r#"INSERT INTO "TelemetryException"
                   ("_id", "createdAt", "updatedAt", "version", "projectId", "primaryEntityId", "primaryEntityType",
                    "fingerprint", "exceptionType", "message", "firstSeenAt", "lastSeenAt", "occuranceCount",
                    "mergedIntoTelemetryExceptionId", "splitFromTelemetryExceptionId")
                   VALUES ($1, NOW(), NOW(), 1, $2, $3::uuid, 'Service', $4, 'TypeError', 'redirect msg',
                           NOW() - ($5 || ' hours')::interval, NOW(), 5, $6, $7)"#,
            )
            .bind(id)
            .bind(project_uuid)
            .bind(SVC_A)
            .bind(fp)
            .bind(offset_hrs.to_string())
            .bind(merged_into)
            .bind(split_from)
            .execute(&mut *conn)
            .await?;
        }
        sqlx::query("RESET session_replication_role")
            .execute(&mut *conn)
            .await?;
    }
    let (st_redir, b_redir) = send_json(
        &router,
        Method::POST,
        &format!("/telemetry-exception/merge-split/{exc_redirect_split}"),
        &user_hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_redir, StatusCode::OK, "merge-split redirect: {b_redir}");
    // Calling merge-split again on exc_redirect_split when exc_redirect_top is now merged into exc_redirect_split
    let (st_redir2, b_redir2) = send_json(
        &router,
        Method::POST,
        &format!("/telemetry-exception/merge-split/{exc_redirect_split}"),
        &user_hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(
        st_redir2,
        StatusCode::OK,
        "merge-split redirect already-merged: {b_redir2}"
    );

    // cloud_cost::accounts::read_cost_accounts against live PG
    let root_props_acct = ou_db_pg::InteractionProps {
        is_root: true,
        tenant_id: Some(TEST_TENANT_ID.to_string()),
        ..ou_db_pg::InteractionProps::default()
    };
    let accts = ou_analytics_api::cloud_cost::accounts::read_cost_accounts(
        &pool,
        TEST_TENANT_ID,
        &root_props_acct,
    )
    .await?;
    assert!(!accts.is_empty());
    let apps = ou_analytics_api::cloud_cost::rules::read_apps(
        &pool,
        project_uuid,
        &[cloud_app.to_string()],
    )
    .await?;
    assert_eq!(apps.len(), 1);

    // AnalyticsApiState builder helpers + read_scope_of + synthetic master-admin heartbeat (user_id=None)
    let state_extra = Arc::new(
        AnalyticsApiState::new(ch_client.clone(), Arc::new(crate::common::HeaderCallers))
            .with_pg_pool(pool.clone())
            .with_realtime_emitter(None)
            .with_audit_log(None)
            .with_source_map_max_bytes(4096)
            .with_previous_encryption_secret(Some("prev-secret".into())),
    );
    assert_eq!(state_extra.source_map_max_bytes(), 4096);
    assert_eq!(
        state_extra.previous_encryption_secret().as_deref(),
        Some("prev-secret")
    );
    let mut scope_hdrs = axum::http::HeaderMap::new();
    scope_hdrs.insert("tenantid", TEST_TENANT_ID.parse()?);
    scope_hdrs.insert("x-ou-is-master-admin", "true".parse()?);
    let (sc_pid, _) = state_extra.read_scope_of(scope_hdrs, "LogItemV3").await?;
    assert_eq!(sc_pid, TEST_TENANT_ID);

    let synth_router = analytics_router(state_extra);
    // Master admin without user_id -> hits `else if caller.is_root || caller.is_master_admin` in heartbeat!
    let (st_hb_ma, b_hb_ma) = send_json(
        &synth_router,
        Method::POST,
        "/telemetry/rum/session-replay/heartbeat",
        &[
            ("tenantid", TEST_TENANT_ID),
            ("x-ou-is-master-admin", "true"),
        ],
        Some(json!({ "viewId": view_id, "secondsWatched": 90 })),
    )
    .await?;
    assert_eq!(st_hb_ma, StatusCode::OK, "synth master admin hb: {b_hb_ma}");
    // Non-root without user_id -> 404
    let (st_hb_nou, _) = send_json(
        &synth_router,
        Method::POST,
        "/telemetry/rum/session-replay/heartbeat",
        &[
            ("tenantid", TEST_TENANT_ID),
            ("x-ou-permissions", "ProjectOwner"),
        ],
        Some(json!({ "viewId": view_id, "secondsWatched": 100 })),
    )
    .await?;
    assert_eq!(st_hb_nou, StatusCode::NOT_FOUND);
    // Synthetic caller (permission_rows empty) on merge -> hits defense-in-depth scope check in merge_summary.rs!
    let (st_synth_empty, _) = send_json(
        &synth_router,
        Method::POST,
        &format!("/telemetry-exception/merge/{exc_surv}"),
        &[
            ("tenantid", TEST_TENANT_ID),
            ("x-ou-user-id", owner_uid),
            (
                "x-ou-permissions",
                "ReadTelemetryException,EditTelemetryException",
            ),
        ],
        Some(json!({ "mergedTelemetryExceptionIds": [] })),
    )
    .await?;
    assert_eq!(st_synth_empty, StatusCode::BAD_REQUEST);
    let (st_synth_merge, b_synth_merge) = send_json(
        &synth_router,
        Method::POST,
        &format!("/telemetry-exception/merge/{exc_surv}"),
        &[
            ("tenantid", TEST_TENANT_ID),
            ("x-ou-user-id", owner_uid),
            (
                "x-ou-permissions",
                "ReadTelemetryException,EditTelemetryException",
            ),
        ],
        Some(json!({ "mergedTelemetryExceptionIds": [exc_third.to_string()] })),
    )
    .await?;
    assert_eq!(
        st_synth_merge,
        StatusCode::OK,
        "synth merge: {b_synth_merge}"
    );

    // AnalyticsApiError::exception_code & From<ScopeError> coverage
    for err in [
        AnalyticsApiError::from(ScopeError::BadData("b".into())),
        AnalyticsApiError::from(ScopeError::NotAuthenticated("u".into())),
        AnalyticsApiError::from(ScopeError::NotAuthorized("a".into())),
        AnalyticsApiError::NotFound("nf".into()),
        AnalyticsApiError::Timeout("to".into()),
        AnalyticsApiError::Internal("int".into()),
    ] {
        let _ = err.exception_code();
    }

    // 4. Prometheus /api/v1/metadata enriched from PG MetricType (CH match + PG-only monotonic/gauge)
    mock.set_responder({
        move |_| {
            (
                200,
                ndjson(&[json!({
                    "name": "http.server.duration",
                    "pointType": "Histogram",
                    "isMonotonic": false
                })]),
            )
        }
    });
    let (st_meta, body_meta) = send_json(
        &router,
        Method::GET,
        "/prometheus/api/v1/metadata",
        &root_hdrs,
        None,
    )
    .await?;
    assert_eq!(st_meta, StatusCode::OK, "pg metadata: {body_meta}");
    let meta_json: Value = serde_json::from_str(&body_meta)?;
    assert!(meta_json["data"].get("http_server_duration").is_some());
    assert!(meta_json["data"].get("pg_only_counter_total").is_some());
    assert!(meta_json["data"].get("pg_only_gauge").is_some());

    // 5. cloud_cost live PG load_facts (OwnerTeam, Label, Environment, App) + read_breakdown (Environment & App with EB)
    let rules = vec![ou_analytics_api::cloud_cost::rules::Rule {
        conditions: vec![
            ou_analytics_api::cloud_cost::rules::Condition {
                field: ou_analytics_api::cloud_cost::rules::Field::OwnerTeam,
                operator: ou_analytics_api::cloud_cost::rules::Operator::Is,
                key: None,
                values: vec![Uuid::new_v4().to_string()],
            },
            ou_analytics_api::cloud_cost::rules::Condition {
                field: ou_analytics_api::cloud_cost::rules::Field::Label,
                operator: ou_analytics_api::cloud_cost::rules::Operator::Is,
                key: None,
                values: vec![LABEL_A.to_string()],
            },
            ou_analytics_api::cloud_cost::rules::Condition {
                field: ou_analytics_api::cloud_cost::rules::Field::Environment,
                operator: ou_analytics_api::cloud_cost::rules::Operator::Is,
                key: None,
                values: vec![cloud_env.to_string()],
            },
            ou_analytics_api::cloud_cost::rules::Condition {
                field: ou_analytics_api::cloud_cost::rules::Field::App,
                operator: ou_analytics_api::cloud_cost::rules::Operator::Is,
                key: None,
                values: vec![cloud_app.to_string()],
            },
        ],
    }];
    let facts =
        ou_analytics_api::cloud_cost::rules::load_facts(&pool, project_uuid, &rules).await?;
    assert!(!facts.environments.is_empty());
    assert!(!facts.account_labels.is_empty());

    let root_props = ou_db_pg::InteractionProps {
        is_root: true,
        tenant_id: Some(TEST_TENANT_ID.to_string()),
        ..ou_db_pg::InteractionProps::default()
    };
    let lists = ou_analytics_api::cloud_cost::platforms::read_platform_lists(
        &pool,
        TEST_TENANT_ID,
        &root_props,
    )
    .await?;
    mock.set_responder({
        move |req| {
            if req.contains("AS tag") {
                (
                    200,
                    ndjson(&[json!({
                        "accountId": "123456789012",
                        "region": "us-east-1",
                        "tag": "eb-web-app",
                        "amount": 25.0
                    })]),
                )
            } else {
                (
                    200,
                    ndjson(&[
                        json!({
                            "accountId": "123456789012",
                            "region": "us-east-1",
                            "service": "Amazon Elastic Compute Cloud - Compute",
                            "resourceId": "arn:aws:eb:prod",
                            "amount": 100.0
                        }),
                        json!({
                            "accountId": "999999999999",
                            "region": "eu-west-1",
                            "service": "Amazon Simple Storage Service",
                            "resourceId": "",
                            "amount": 15.0
                        }),
                    ]),
                )
            }
        }
    });
    let root_caller = ou_analytics_api::scope::CallerContext {
        is_root: true,
        tenant_id: Some(TEST_TENANT_ID.to_string()),
        ..ou_analytics_api::scope::CallerContext::default()
    };
    let reader =
        ou_analytics_api::cloud_cost::reader::CloudCostReader::new(&ch_client, &root_caller);
    let cost_scope = ou_analytics_api::cloud_cost::reader::CostScope {
        cloud_account_ids: None,
        resource_id: None,
        services: None,
        currency: "USD".to_string(),
        start: Utc::now() - Duration::days(7),
        end: Utc::now(),
        basis: ou_analytics_api::cloud_cost::reader::Basis::Billed,
    };
    let bd_env = ou_analytics_api::cloud_cost::breakdown::read_breakdown(
        &reader,
        &cost_scope,
        ou_analytics_api::cloud_cost::breakdown::Dimension::Environment,
        None,
        Some(&lists),
    )
    .await?;
    assert!(bd_env.total >= 0.0);
    let bd_app = ou_analytics_api::cloud_cost::breakdown::read_breakdown(
        &reader,
        &cost_scope,
        ou_analytics_api::cloud_cost::breakdown::Dimension::App,
        None,
        Some(&lists),
    )
    .await?;
    assert!(bd_app.total >= 0.0);
    let tot = reader.total(&cost_scope).await?;
    assert!(tot >= 0.0);

    // 6. audit_log_access live PG hold_entries_to_reader & read_related_record_names_for_held_entry
    let reader_props = ou_db_pg::InteractionProps {
        tenant_id: Some(TEST_TENANT_ID.to_string()),
        user_id: Some(owner_uid.to_string()),
        user_tenant_access_permission: std::collections::HashMap::from([(
            TEST_TENANT_ID.to_string(),
            UserTenantAccessPermission {
                permissions: vec![
                    UserPermission::allow("ReadMonitor"),
                    UserPermission::allow("ReadLabel"),
                ],
                is_sso_sign_in_awaited: false,
            },
        )]),
        ..ou_db_pg::InteractionProps::default()
    };
    let mut entries = vec![json!({
        "projectId": TEST_TENANT_ID,
        "resourceType": "Monitor",
        "resourceId": mon_id.to_string(),
        "resourceName": "API Health",
        "changes": [{
            "field": "labels",
            "oldValue": [],
            "newValue": [{ "_id": LABEL_A, "name": "team-a" }]
        }]
    })];
    ou_analytics_api::audit_log_access::hold_entries_to_reader(
        &mut entries,
        &reader_props,
        Some(&pool),
    )
    .await;
    let related = ou_analytics_api::audit_log_access::read_related_record_names_for_held_entry(
        &entries[0],
        &reader_props,
        Some(&pool),
    )
    .await;
    assert!(related["fields"].is_object());

    Ok(())
}

// ============================================================================
// #16528 (R3-T1-03): MultiSearch.fields Guard (AuditLog [HIDDEN] + CH Column RBAC)
// ============================================================================

#[tokio::test]
async fn r3_t1_03_multi_search_fields_cannot_bypass_audit_log_hidden_guards_or_ch_column_rbac(
) -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch_client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed_labeled_project_resources(&pool, TEST_TENANT_ID).await?;

    let secret_mon_id = Uuid::new_v4().to_string();
    let entry_id = Uuid::new_v4().to_string();
    let now_str = Utc::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let future_str = (Utc::now() + Duration::days(30))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();

    let audit_row = json!({
        "_id": entry_id,
        "createdAt": now_str,
        "projectId": TEST_TENANT_ID,
        "time": now_str,
        "actorType": "User",
        "actorId": Uuid::new_v4().to_string(),
        "actorName": "Admin",
        "actorEmail": "admin@example.com",
        "action": "Update",
        "resourceType": "Monitor",
        "resourceId": secret_mon_id,
        "resourceName": "TopSecret-Monitor-Name",
        "changes": serde_json::to_string(&json!([{
            "field": "name",
            "oldValue": "old-secret",
            "newValue": "TopSecret-Change-Token"
        }]))?,
        "retentionDate": future_str,
    });
    ch_client
        .insert_json_each_row_bytes("AuditLogV2", format!("{audit_row}\n").as_bytes())
        .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new("r3-t1-03-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: TEST_TENANT_ID.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });

    // User reads AuditLog, and reads Monitor ONLY on LABEL_A (not project-wide),
    // plus reads telemetry logs (where `retentionDate` is denied).
    let uid = "aa110000-0000-4000-8000-000000000001";
    let bearer = add_user(
        &resolver,
        TEST_TENANT_ID,
        uid,
        vec![
            perm("ReadAuditLog", &[], false),
            perm("ReadMonitor", &[LABEL_A], false),
            perm("ReadTelemetryServiceLog", &[], false),
        ],
    )?;

    let router = build_live_router(ch_client, resolver, pool, false);
    let hdrs = [
        ("authorization", bearer.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];

    // 1. AuditLog get-list with top-level MultiSearch targeting hidden `changes` and `resourceName`
    //    must hold the query to types read in full (Monitor is NOT read in full -> 0 rows).
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/audit-log/get-list",
        &hdrs,
        Some(json!({
            "query": {
                "action": {
                    "_type": "MultiSearch",
                    "fields": ["changes", "resourceName"],
                    "value": "TopSecret"
                }
            }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let list_json: Value = serde_json::from_str(&body)?;
    assert_eq!(
        list_json["data"].as_array().map(Vec::len),
        Some(0),
        "MultiSearch.fields must not oracle hidden AuditLog rows on get-list: {list_json}"
    );

    // 2. AuditLog count with MultiSearch targeting `changes` must return 0.
    let (st_cnt, body_cnt) = send_json(
        &router,
        Method::POST,
        "/audit-log/count",
        &hdrs,
        Some(json!({
            "query": {
                "action": {
                    "_type": "MultiSearch",
                    "fields": ["changes"],
                    "value": "TopSecret-Change-Token"
                }
            }
        })),
    )
    .await?;
    assert_eq!(st_cnt, StatusCode::OK, "{body_cnt}");
    let cnt_json: Value = serde_json::from_str(&body_cnt)?;
    assert_eq!(
        cnt_json["count"], 0,
        "MultiSearch.fields must not oracle hidden AuditLog rows on count: {cnt_json}"
    );

    // 3. AuditLog aggregate with MultiSearch inside an operator array targeting `resourceName`
    //    must return empty data.
    let start_iso = (Utc::now() - Duration::hours(1)).to_rfc3339();
    let end_iso = (Utc::now() + Duration::hours(1)).to_rfc3339();
    let (st_agg, body_agg) = send_json(
        &router,
        Method::POST,
        "/audit-log/aggregate",
        &hdrs,
        Some(json!({
            "aggregateBy": {
                "query": {
                    "action": [
                        { "_type": "NotNull" },
                        {
                            "_type": "MultiSearch",
                            "fields": ["resourceName"],
                            "value": "TopSecret-Monitor-Name"
                        }
                    ]
                },
                "startTimestamp": start_iso,
                "endTimestamp": end_iso,
                "aggregationType": "Count",
                "aggregateColumnName": "_id",
                "aggregationTimestampColumnName": "createdAt",
                "aggregationInterval": "Hour"
            }
        })),
    )
    .await?;
    assert_eq!(st_agg, StatusCode::OK, "{body_agg}");
    let agg_json: Value = serde_json::from_str(&body_agg)?;
    assert_eq!(
        agg_json["data"].as_array().map(Vec::len),
        Some(0),
        "MultiSearch.fields in operator array must not oracle hidden AuditLog rows on aggregate: {agg_json}"
    );

    // 4. ClickHouse column RBAC: placing denied `retentionDate` inside MultiSearch.fields
    //    (both top-level and inside an operator array) must be refused with 422 NotAuthorized.
    for query_payload in [
        json!({
            "body": {
                "_type": "MultiSearch",
                "fields": ["retentionDate"],
                "value": "202"
            }
        }),
        json!({
            "body": [
                { "_type": "NotNull" },
                {
                    "_type": "MultiSearch",
                    "fields": ["retentionDate"],
                    "value": "202"
                }
            ]
        }),
    ] {
        let (st_col, body_col) = send_json(
            &router,
            Method::POST,
            "/logs/get-list",
            &hdrs,
            Some(json!({ "query": query_payload })),
        )
        .await?;
        assert_eq!(
            st_col,
            StatusCode::UNPROCESSABLE_ENTITY,
            "MultiSearch.fields referencing denied column must be rejected with 422: {body_col}"
        );
    }

    Ok(())
}

// ============================================================================
// #16529 (R3-T1-04): ClickHouse TableBillingAccessControl & Unpaid Lockout
// ============================================================================

#[tokio::test]
async fn r3_t1_04_clickhouse_table_billing_and_unpaid_lockout_enforced() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch_client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed_labeled_project_resources(&pool, TEST_TENANT_ID).await?;

    let second_project = "22222222-2222-4222-8222-222222222222";
    let now_str = Utc::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let future_str = (Utc::now() + Duration::days(30))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let audit_a = json!({
        "_id": Uuid::new_v4().to_string(),
        "createdAt": now_str,
        "projectId": TEST_TENANT_ID,
        "time": now_str,
        "actorType": "User",
        "actorId": Uuid::new_v4().to_string(),
        "actorName": "Owner",
        "actorEmail": "owner@example.com",
        "action": "Create",
        "resourceType": "Monitor",
        "resourceId": Uuid::new_v4().to_string(),
        "resourceName": "Enterprise-Project-Monitor",
        "changes": "[]",
        "retentionDate": future_str,
    });
    let audit_b = json!({
        "_id": Uuid::new_v4().to_string(),
        "createdAt": now_str,
        "projectId": second_project,
        "time": now_str,
        "actorType": "User",
        "actorId": Uuid::new_v4().to_string(),
        "actorName": "Owner",
        "actorEmail": "owner@example.com",
        "action": "Create",
        "resourceType": "Monitor",
        "resourceId": Uuid::new_v4().to_string(),
        "resourceName": "Free-Project-Monitor",
        "changes": "[]",
        "retentionDate": future_str,
    });
    ch_client
        .insert_json_each_row_bytes("AuditLogV2", format!("{audit_a}\n{audit_b}\n").as_bytes())
        .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new("r3-t1-04-secret"));
    let owner_uid = "bb220000-0000-4000-8000-000000000001";
    let admin_uid = "bb220000-0000-4000-8000-000000000002";

    resolver.set_user_global_permissions(
        owner_uid,
        UserGlobalAccessPermission {
            project_ids: vec![TEST_TENANT_ID.to_string(), second_project.to_string()],
            global_permissions: Vec::new(),
        },
    );
    for pid in [TEST_TENANT_ID, second_project] {
        resolver.set_user_tenant_permissions(
            owner_uid,
            pid,
            UserTenantAccessPermission {
                permissions: vec![perm("ProjectOwner", &[], false)],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
    }
    let owner_token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: owner_uid.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    let owner_bearer = format!("Bearer {owner_token}");

    let admin_token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: admin_uid.to_string(),
        session_id: None,
        is_master_admin: true,
        exp: None,
    })?;
    let admin_bearer = format!("Bearer {admin_token}");

    let billed_router =
        build_live_router(ch_client.clone(), Arc::clone(&resolver), pool.clone(), true);
    let self_hosted_router = build_live_router(ch_client, Arc::clone(&resolver), pool, false);
    let owner_hdrs = [
        ("authorization", owner_bearer.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];
    let admin_hdrs = [
        ("authorization", admin_bearer.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];

    // 1. AuditLogV2 (Enterprise-gated) enforces plan tiers, unpaid lockout, and fail-closed unknown plan.
    for (plan, unpaid, expected_status) in [
        (Some(PlanType::Free), false, StatusCode::PAYMENT_REQUIRED),
        (Some(PlanType::Growth), false, StatusCode::PAYMENT_REQUIRED),
        (Some(PlanType::Scale), false, StatusCode::PAYMENT_REQUIRED),
        (Some(PlanType::Enterprise), false, StatusCode::OK),
        (
            Some(PlanType::Enterprise),
            true,
            StatusCode::PAYMENT_REQUIRED,
        ),
        (None, false, StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        resolver.add_project(ProjectAuthState {
            project_id: TEST_TENANT_ID.to_string(),
            is_blocked: false,
            current_plan: plan,
            is_subscription_unpaid: unpaid,
            requires_sso: false,
        });
        for path in ["/audit-log/get-list", "/audit-log/count"] {
            let (st, body) = send_json(
                &billed_router,
                Method::POST,
                path,
                &owner_hdrs,
                Some(json!({})),
            )
            .await?;
            assert_eq!(
                st, expected_status,
                "{path} plan={plan:?} unpaid={unpaid}: {body}"
            );
        }
    }

    // 2. LogItemV3 (ungated table) still enforces unpaid subscription lockout (HTTP 402),
    //    while allowing paid Free plan (HTTP 200).
    resolver.add_project(ProjectAuthState {
        project_id: TEST_TENANT_ID.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Free),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let (st_free_log, body_free_log) = send_json(
        &billed_router,
        Method::POST,
        "/logs/get-list",
        &owner_hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_free_log, StatusCode::OK, "{body_free_log}");

    resolver.add_project(ProjectAuthState {
        project_id: TEST_TENANT_ID.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Free),
        is_subscription_unpaid: true,
        requires_sso: false,
    });
    let (st_unpaid_log, body_unpaid_log) = send_json(
        &billed_router,
        Method::POST,
        "/logs/get-list",
        &owner_hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(
        st_unpaid_log,
        StatusCode::PAYMENT_REQUIRED,
        "unpaid project must receive 402 on LogItemV3: {body_unpaid_log}"
    );

    // 3. Master admin bypasses billing & unpaid lockout; self-hosted (BILLING_ENABLED=false) bypasses too.
    let (st_admin, body_admin) = send_json(
        &billed_router,
        Method::POST,
        "/audit-log/get-list",
        &admin_hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_admin, StatusCode::OK, "{body_admin}");

    let (st_sh, body_sh) = send_json(
        &self_hosted_router,
        Method::POST,
        "/audit-log/get-list",
        &owner_hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_sh, StatusCode::OK, "{body_sh}");

    // 4. Multi-tenant read filters out projects whose plan does not satisfy AuditLogV2 (Enterprise).
    resolver.add_project(ProjectAuthState {
        project_id: TEST_TENANT_ID.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.add_project(ProjectAuthState {
        project_id: second_project.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Free),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let mt_hdrs = [
        ("authorization", owner_bearer.as_str()),
        ("is-multi-tenant-query", "true"),
    ];
    let (st_mt, body_mt) = send_json(
        &billed_router,
        Method::POST,
        "/audit-log/get-list",
        &mt_hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_mt, StatusCode::OK, "{body_mt}");
    let mt_json: Value = serde_json::from_str(&body_mt)?;
    let mt_rows = mt_json["data"].as_array().ok_or("expected data array")?;
    assert_eq!(
        mt_rows.len(),
        1,
        "only Enterprise project's row should be returned: {mt_json}"
    );
    assert_eq!(mt_rows[0]["resourceName"], "Enterprise-Project-Monitor");

    // 5. All 5 Growth-gated RUM ClickHouse models enforce Growth gate in authorize_and_scope_query.
    for rum_table_name in [
        "RumSessionV1",
        "RumSessionChunkV1",
        "RumProductAnalyticsEventV1",
        "RumProductAnalyticsSessionV1",
        "RumProductAnalyticsUserV1",
    ] {
        let desc = ou_schema_ir::find_ch_table(rum_table_name).ok_or(rum_table_name)?;
        let mut free_caller =
            ou_analytics_api::scope::CallerContext::project_owner(TEST_TENANT_ID, owner_uid);
        free_caller.is_billing_enabled = true;
        free_caller.current_plan = Some(PlanType::Free);
        let mut q = serde_json::Map::new();
        let err = ou_analytics_api::scope::authorize_and_scope_query(
            &free_caller,
            desc,
            ou_analytics_api::scope::OperationKind::Read,
            &mut q,
            &[],
        );
        assert!(
            matches!(
                err,
                Err(ou_analytics_api::scope::ScopeError::PaymentRequired(_))
            ),
            "{rum_table_name} must reject Free plan with PaymentRequired: {err:?}"
        );

        let mut growth_caller = free_caller.clone();
        growth_caller.current_plan = Some(PlanType::Growth);
        let mut q2 = serde_json::Map::new();
        ou_analytics_api::scope::authorize_and_scope_query(
            &growth_caller,
            desc,
            ou_analytics_api::scope::OperationKind::Read,
            &mut q2,
            &[],
        )?;
    }

    Ok(())
}

// ============================================================================
// #16595 (R3-T6-11): Session Replay Chunks Byte-Bounded Inside ClickHouse
// ============================================================================

#[tokio::test]
async fn r3_t6_11_session_replay_chunks_bounded_inside_clickhouse() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch_client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed_labeled_project_resources(&pool, TEST_TENANT_ID).await?;

    let session_id = "r3-t6-11-bounded-session";
    let tab_id = "tab-main";
    let now_str = Utc::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let future_str = (Utc::now() + Duration::days(30))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();

    // Seed RumSessionV1 header
    let hdr_row = json!({
        "_id": Uuid::new_v4().to_string(),
        "createdAt": now_str,
        "projectId": TEST_TENANT_ID,
        "rumApplicationId": APP_A,
        "primaryEntityId": APP_A,
        "primaryEntityType": "RumApplication",
        "startTime": now_str,
        "endTime": now_str,
        "sessionId": session_id,
        "version": 1,
        "isFinalized": true,
        "retentionDate": future_str,
    });
    ch_client
        .insert_json_each_row_bytes("RumSessionV1Local", format!("{hdr_row}\n").as_bytes())
        .await?;

    // Seed 3 chunks of 3 MiB each (MAX_SESSION_REPLAY_READ_BYTES = 8 MiB):
    // - chunk 0 (3 MiB) + chunk 1 (3 MiB) = 6 MiB <= 8 MiB -> served
    // - chunk 2 (3 MiB) pushes cumulative to 9 MiB > 8 MiB -> ClickHouse sets isServed=0, servedPayload=""
    let payload_3m = "x".repeat(3 * 1024 * 1024);
    for idx in 0_u32..3 {
        let row = json!({
            "_id": Uuid::new_v4().to_string(),
            "createdAt": now_str,
            "projectId": TEST_TENANT_ID,
            "rumApplicationId": APP_A,
            "primaryEntityId": APP_A,
            "primaryEntityType": "RumApplication",
            "sessionId": session_id,
            "tabId": tab_id,
            "chunkIndex": idx,
            "version": 1,
            "sessionStartTime": now_str,
            "chunkStartTime": now_str,
            "chunkEndTime": now_str,
            "payloadEncoding": "raw",
            "payload": payload_3m,
            "payloadBytes": payload_3m.len(),
            "retentionDate": future_str,
        });
        ch_client
            .insert_json_each_row_bytes("RumSessionChunkV1Local", format!("{row}\n").as_bytes())
            .await?;
    }

    let resolver = Arc::new(InMemoryAuthResolver::new("r3-t6-11-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: TEST_TENANT_ID.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let uid = "cc330000-0000-4000-8000-000000000001";
    let bearer = add_user(
        &resolver,
        TEST_TENANT_ID,
        uid,
        vec![perm("ProjectOwner", &[], false)],
    )?;
    let router = build_live_router(ch_client, resolver, pool, true);

    let req = axum::http::Request::builder()
        .method(Method::POST)
        .uri("/telemetry/rum/session-replay/chunks")
        .header("content-type", "application/json")
        .header("authorization", bearer)
        .header("tenantid", TEST_TENANT_ID)
        .body(axum::body::Body::from(
            json!({
                "rumApplicationId": APP_A,
                "sessionId": session_id,
                "tabId": tab_id,
                "chunkIndexes": [0, 1, 2],
            })
            .to_string(),
        ))?;
    let resp = router.oneshot(req).await?;
    assert_eq!(resp.status(), StatusCode::OK);
    let omitted = resp
        .headers()
        .get("x-oneuptime-replay-omitted-chunks")
        .and_then(|v| v.to_str().ok())
        .map(ToString::to_string);
    assert_eq!(
        omitted.as_deref(),
        Some("2"),
        "chunk 2 must be omitted by ClickHouse window cap"
    );
    let body_bytes = axum::body::to_bytes(resp.into_body(), 10 * 1024 * 1024).await?;
    // Two served frames: 2 * (8-byte header + 3 MiB payload)
    assert_eq!(body_bytes.len(), 2 * (8 + 3 * 1024 * 1024));

    Ok(())
}

/// Regression test for A5-T4-01 (#16845) & A5-T4-04 (#16848):
/// - Enforces per-application label, label-block, and `Owned` scope on
///   `ReadRumSessionReplayPayload` across `/list`, `/manifest`, `/chunks`,
///   `/views`, `/heartbeat`, `/users`, and `/user-flow`.
/// - Confirms non-admin callers with the real `ReadRumSessionReplayPayload`
///   permission (not the phantom `ReadRumSessionReplayIdentity`) receive
///   identified user labels/traits only on apps within their payload scope.
#[tokio::test]
async fn a5_t4_01_and_04_session_replay_per_app_payload_and_identity_scope() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch_client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed_labeled_project_resources(&pool, TEST_TENANT_ID).await?;

    let owner_uid = "dd440000-0000-4000-8000-000000000003";
    let mut conn = pool.acquire().await?;
    sqlx::query("SET session_replication_role = replica")
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "createdAt", "updatedAt", "version", "name", "slug", "email")
           VALUES ($1::uuid, NOW(), NOW(), 1, 'Owner User', 'owner-a5-user', 'owner-a5@example.com')
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(owner_uid)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        r#"INSERT INTO "RumApplicationOwnerUser" ("_id", "createdAt", "updatedAt", "version", "projectId", "rumApplicationId", "userId")
           VALUES ($1::uuid, NOW(), NOW(), 1, $2::uuid, $3::uuid, $4::uuid)"#,
    )
    .bind(Uuid::new_v4())
    .bind(TEST_TENANT_ID)
    .bind(APP_A)
    .bind(owner_uid)
    .execute(&mut *conn)
    .await?;
    for (app_id, sess_id) in [(APP_A, "a5-sess-app-a"), (APP_B, "a5-sess-app-b")] {
        sqlx::query(
            r#"INSERT INTO "RumSessionReplayView" ("_id", "createdAt", "updatedAt", "version", "projectId", "rumApplicationId", "sessionId", "viewedByUserId", "viewedAt", "secondsWatched", "accessReason")
               VALUES ($1::uuid, NOW(), NOW(), 1, $2::uuid, $3::uuid, $4, $5::uuid, NOW(), 42, 'Audit check')"#,
        )
        .bind(Uuid::new_v4())
        .bind(TEST_TENANT_ID)
        .bind(app_id)
        .bind(sess_id)
        .bind(owner_uid)
        .execute(&mut *conn)
        .await?;
    }
    sqlx::query("RESET session_replication_role")
        .execute(&mut *conn)
        .await?;

    let now = Utc::now();
    let ts = (now - Duration::minutes(5))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let keep = (now + Duration::days(30))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let shared_user_key = "shared-a5-user-key";

    for (app_id, sess_id, label, traits) in [
        (
            APP_A,
            "a5-sess-app-a",
            "alice-app-a@example.com",
            json!({"plan": "enterprise-a"}),
        ),
        (
            APP_B,
            "a5-sess-app-b",
            "bob-secret-app-b@example.com",
            json!({"plan": "secret-b"}),
        ),
    ] {
        let hdr = json!({
            "_id": Uuid::new_v4().to_string(),
            "createdAt": ts,
            "projectId": TEST_TENANT_ID,
            "rumApplicationId": app_id,
            "primaryEntityId": app_id,
            "primaryEntityType": "RumApplication",
            "sessionId": sess_id,
            "identifiedUserKey": shared_user_key,
            "identifiedUserLabel": label,
            "identifiedUserTraits": traits,
            "startTime": ts,
            "endTime": ts,
            "isFinalized": 1,
            "isPinnedCopy": 0,
            "deviceType": "desktop",
            "countryCode": "US",
            "version": 1,
            "retentionDate": keep,
        });
        ch_client
            .insert_json_each_row_bytes("RumSessionV1Local", format!("{hdr}\n").as_bytes())
            .await?;
        let chunk = json!({
            "_id": Uuid::new_v4().to_string(),
            "createdAt": ts,
            "projectId": TEST_TENANT_ID,
            "rumApplicationId": app_id,
            "primaryEntityId": app_id,
            "primaryEntityType": "RumApplication",
            "sessionId": sess_id,
            "tabId": "tab-1",
            "chunkIndex": 0,
            "version": 1,
            "sessionStartTime": ts,
            "chunkStartTime": ts,
            "chunkEndTime": ts,
            "payloadEncoding": "raw",
            "payload": r#"[{"type":4}]"#,
            "payloadBytes": 12,
            "retentionDate": keep,
        });
        ch_client
            .insert_json_each_row_bytes("RumSessionChunkV1Local", format!("{chunk}\n").as_bytes())
            .await?;
    }

    let resolver = Arc::new(InMemoryAuthResolver::new("a5-t4-01-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: TEST_TENANT_ID.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: false,
        requires_sso: false,
    });

    // 1. Project-wide ReadRumSessionReplay + Label-A-only ReadRumSessionReplayPayload.
    let tok_label_a = add_user(
        &resolver,
        TEST_TENANT_ID,
        "dd440000-0000-4000-8000-000000000001",
        vec![
            perm("ReadRumSessionReplay", &[], false),
            perm("ReadRumSessionReplayPayload", &[LABEL_A], false),
        ],
    )?;
    // 2. Project-wide ReadRumSessionReplay + Project-wide Payload BLOCKED on LABEL_B.
    let tok_blocked_b = add_user(
        &resolver,
        TEST_TENANT_ID,
        "dd440000-0000-4000-8000-000000000002",
        vec![
            perm("ReadRumSessionReplay", &[], false),
            perm("ReadRumSessionReplayPayload", &[], false),
            perm("ReadRumSessionReplayPayload", &[LABEL_B], true),
        ],
    )?;
    // 3. Project-wide ReadRumSessionReplay + Owned ReadRumSessionReplayPayload (owns APP_A only).
    let tok_owned_a = add_user(
        &resolver,
        TEST_TENANT_ID,
        owner_uid,
        vec![
            perm("ReadRumSessionReplay", &[], false),
            UserPermission {
                permission: "ReadRumSessionReplayPayload".to_string(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: Some(PermissionScope::Owned),
                team_id: None,
                team_name: None,
            },
        ],
    )?;

    let router = build_live_router(ch_client, resolver, pool, true);
    let h_label_a = [
        ("authorization", tok_label_a.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];
    let h_blocked_b = [
        ("authorization", tok_blocked_b.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];
    let h_owned_a = [
        ("authorization", tok_owned_a.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];

    // All three scoped callers MUST succeed on APP_A and be refused (403/404) on APP_B across
    // /manifest, /chunks, /views, and /heartbeat (even when rumApplicationId is omitted!).
    for (tag, hdrs) in [
        ("label_a", h_label_a),
        ("blocked_b", h_blocked_b),
        ("owned_a", h_owned_a),
    ] {
        // /manifest
        let (st_a, body_a) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/manifest",
            &hdrs,
            Some(json!({"sessionId": "a5-sess-app-a"})),
        )
        .await?;
        assert_eq!(st_a, StatusCode::OK, "{tag} manifest APP_A: {body_a}");
        let man_a: Value = serde_json::from_str(&body_a)?;
        assert_eq!(
            man_a["session"]["identifiedUserLabel"], "alice-app-a@example.com",
            "{tag} A5-T4-04 real ReadRumSessionReplayPayload must expose identity on APP_A: {man_a}"
        );
        let (st_b, body_b) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/manifest",
            &hdrs,
            Some(json!({"sessionId": "a5-sess-app-b"})),
        )
        .await?;
        assert!(
            matches!(st_b, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND),
            "{tag} manifest APP_B must be refused, got {st_b}: {body_b}"
        );

        // /chunks
        let (st_ca, _) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/chunks",
            &hdrs,
            Some(json!({
                "rumApplicationId": APP_A,
                "sessionId": "a5-sess-app-a",
                "tabId": "tab-1",
                "chunkIndexes": [0],
            })),
        )
        .await?;
        assert_eq!(st_ca, StatusCode::OK, "{tag} chunks APP_A");
        let (st_cb, body_cb) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/chunks",
            &hdrs,
            Some(json!({
                "rumApplicationId": APP_B,
                "sessionId": "a5-sess-app-b",
                "tabId": "tab-1",
                "chunkIndexes": [0],
            })),
        )
        .await?;
        assert!(
            matches!(st_cb, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND),
            "{tag} chunks APP_B must be refused, got {st_cb}: {body_cb}"
        );

        // /views
        let (st_va, body_va) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/views",
            &hdrs,
            Some(json!({"sessionId": "a5-sess-app-a"})),
        )
        .await?;
        assert_eq!(st_va, StatusCode::OK, "{tag} views APP_A: {body_va}");
        let (st_vb, body_vb) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/views",
            &hdrs,
            Some(json!({"sessionId": "a5-sess-app-b"})),
        )
        .await?;
        assert!(
            matches!(st_vb, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND),
            "{tag} views APP_B must be refused, got {st_vb}: {body_vb}"
        );

        // /heartbeat
        let (st_ha, body_ha) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/heartbeat",
            &hdrs,
            Some(json!({
                "rumApplicationId": APP_A,
                "sessionId": "a5-sess-app-a",
                "secondsWatchedDelta": 5,
            })),
        )
        .await?;
        assert_eq!(st_ha, StatusCode::OK, "{tag} heartbeat APP_A: {body_ha}");
        let (st_hb, body_hb) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/heartbeat",
            &hdrs,
            Some(json!({
                "rumApplicationId": APP_B,
                "sessionId": "a5-sess-app-b",
                "secondsWatchedDelta": 5,
            })),
        )
        .await?;
        assert!(
            matches!(st_hb, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND),
            "{tag} heartbeat APP_B must be refused, got {st_hb}: {body_hb}"
        );

        // /list (project-wide): returns both sessions, exposes identity on APP_A, strips APP_B!
        let (st_list, body_list) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/list",
            &hdrs,
            Some(json!({"limit": 10})),
        )
        .await?;
        assert_eq!(st_list, StatusCode::OK, "{tag} list: {body_list}");
        let list_v: Value = serde_json::from_str(&body_list)?;
        let sessions = list_v["sessions"].as_array().ok_or("sessions array")?;
        let row_a = sessions
            .iter()
            .find(|s| s["sessionId"] == "a5-sess-app-a")
            .ok_or("missing APP_A session")?;
        let row_b = sessions
            .iter()
            .find(|s| s["sessionId"] == "a5-sess-app-b")
            .ok_or("missing APP_B session")?;
        assert_eq!(row_a["identifiedUserLabel"], "alice-app-a@example.com");
        assert!(
            row_b.get("identifiedUserLabel").is_none()
                || row_b["identifiedUserLabel"].is_null()
                || row_b["identifiedUserLabel"] == "",
            "{tag} APP_B identity leaked in /list: {row_b}"
        );
        assert!(
            !body_list.contains("bob-secret-app-b@example.com"),
            "{tag} APP_B secret label appeared in /list: {body_list}"
        );

        // /list search for APP_B's user label must NOT leak APP_B!
        let (st_srch, body_srch) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/list",
            &hdrs,
            Some(json!({"filters": {"search": "bob-secret-app-b"}})),
        )
        .await?;
        assert_eq!(st_srch, StatusCode::OK, "{tag} search: {body_srch}");
        let srch_v: Value = serde_json::from_str(&body_srch)?;
        assert_eq!(
            srch_v["sessions"].as_array().map(Vec::len),
            Some(0),
            "{tag} search leaked APP_B via identity label: {body_srch}"
        );

        // /users (project-wide): exposes APP_A label, NEVER APP_B label!
        let (st_usr, body_usr) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/users",
            &hdrs,
            Some(json!({"limit": 10})),
        )
        .await?;
        assert_eq!(st_usr, StatusCode::OK, "{tag} users: {body_usr}");
        assert!(
            body_usr.contains("alice-app-a@example.com"),
            "{tag} expected APP_A label in /users: {body_usr}"
        );
        assert!(
            !body_usr.contains("bob-secret-app-b@example.com"),
            "{tag} APP_B label leaked in /users: {body_usr}"
        );

        // /user-flow with identifiedUserRef: only APP_A sessions returned (never APP_B)!
        let user_ref = row_a["identifiedUserRef"]
            .as_str()
            .ok_or("missing identifiedUserRef")?;
        let (st_flow, body_flow) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/user-flow",
            &hdrs,
            Some(json!({"identifiedUserRef": user_ref})),
        )
        .await?;
        assert_eq!(st_flow, StatusCode::OK, "{tag} user-flow: {body_flow}");
        assert!(
            body_flow.contains("a5-sess-app-a"),
            "{tag} expected APP_A session in /user-flow: {body_flow}"
        );
        assert!(
            !body_flow.contains("a5-sess-app-b")
                && !body_flow.contains("bob-secret-app-b@example.com"),
            "{tag} APP_B leaked in /user-flow by identifiedUserRef: {body_flow}"
        );
    }

    Ok(())
}
