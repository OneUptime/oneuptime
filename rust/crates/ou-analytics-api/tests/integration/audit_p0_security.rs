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
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Instant;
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
    // User 2: ReadRumSessionReplay project-wide, ReadRumSessionReplayIdentity scoped to LABEL_A ONLY.
    let u_id_label_a = add_user(
        &resolver,
        TEST_TENANT_ID,
        "11110000-0000-4000-8000-000000000102",
        vec![
            perm("ReadRumSessionReplay", &[], false),
            perm("ReadRumSessionReplayIdentity", &[LABEL_A], false),
        ],
    )?;
    // User 3: ReadRumSessionReplay + ReadRumSessionReplayIdentity project-wide, but Identity BLOCKED on LABEL_A.
    let u_id_blocked_a = add_user(
        &resolver,
        TEST_TENANT_ID,
        "11110000-0000-4000-8000-000000000103",
        vec![
            perm("ReadRumSessionReplay", &[], false),
            perm("ReadRumSessionReplayIdentity", &[], false),
            perm("ReadRumSessionReplayIdentity", &[LABEL_A], true),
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

    let router = build_live_router(ch_client, resolver, pool.clone(), false);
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

    Ok(())
}
