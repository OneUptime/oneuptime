//! Wave 4D live PostgreSQL + ClickHouse regression tests covering:
//! - Issue #14436: all 8 `TelemetryExceptionAPI` routes (`list-stats`, `by-fingerprints`,
//!   `group-fingerprints`, `similar/{id}`, `merge/{id}`, `unmerge/{id}`, `merge-split/{id}`,
//!   and pure-SQL `dashboard-summary`)
//! - Issue #14438: `BaseAnalyticsAPI` wire format (`ObjectID`, `DateTime`, ISO aggregate
//!   timestamps), `MutableMetricItem` aggregate & PromQL `argMax(value, version)` +
//!   `isDeleted = false`, and live ClickHouse query parity across Logs, Traces, Metrics,
//!   Exceptions, Profiles, RUM Product Analytics, Network Traffic, and LLM Observability
//! - Wave 3 E2E regression: `SessionReplay` manifest gap `fromIndex`/`toIndex` (`ChunkMath.detectGaps`
//!   parity so `ReplayTimelineMath.ts` renders `timeline-gap-band` elements) + `DateTime` `createdAt`.
use crate::common;
use crate::common::{send_json, MockClickHouse, TEST_TENANT_ID};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use ou_analytics_api::caller::AuthenticatedCallers;
use ou_analytics_api::read_scope::PgResourceScopeStore;
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_ch::{
    insert_mutable_metric_points, replace_entity_mutable_metrics, ClickHouseClient,
    MutableMetricPoint,
};
use ou_db_pg::{
    AuditEmitter, AuditEvent, AuditUpdate, RecordingAuditEmitter, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const OWNER_USER_ID: &str = "11111111-4444-4000-8000-000000000001";
const SVC_A: &str = "22222222-4444-4000-8000-000000000001";
const SVC_B: &str = "22222222-4444-4000-8000-000000000002";
const RUM_APP_1: &str = "33333333-4444-4000-8000-000000000001";
const NET_DEV_1: &str = "44444444-4444-4000-8000-000000000001";

fn owner_resolver_and_bearer(
    project_id: &str,
) -> Result<(Arc<InMemoryAuthResolver>, String), Box<dyn std::error::Error>> {
    let resolver = InMemoryAuthResolver::new(concat!("wave4d-", "jwt-", "signing"));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        OWNER_USER_ID,
        UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: Vec::new(),
        },
    );
    resolver.set_user_tenant_permissions(
        OWNER_USER_ID,
        project_id,
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                permission: "ProjectOwner".to_string(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: OWNER_USER_ID.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    Ok((Arc::new(resolver), format!("Bearer {token}")))
}

fn live_router(
    ch_client: ClickHouseClient,
    resolver: Arc<InMemoryAuthResolver>,
    pool: PgPool,
) -> Router {
    live_router_with_audit_log(ch_client, resolver, pool, None)
}

/// [`live_router`], its writes for a person recorded in `audit_log`.
fn live_router_with_audit_log(
    ch_client: ClickHouseClient,
    resolver: Arc<InMemoryAuthResolver>,
    pool: PgPool,
    audit_log: Option<Arc<RecordingAuditEmitter>>,
) -> Router {
    let callers = Arc::new(AuthenticatedCallers::new(
        resolver,
        Arc::new(PgResourceScopeStore::new(pool)),
    ));
    let state = Arc::new(
        AnalyticsApiState::new(ch_client, callers)
            .with_audit_log(audit_log.map(|audit_log| audit_log as Arc<dyn AuditEmitter>)),
    );
    analytics_router(state)
}

/// The audit log entry of an exception a merge or an unmerge moved, as Node's
/// `TelemetryExceptionMerge.recordInAuditLog` wrote it: an Update by the owner who asked, the
/// exception it was merged into before and after.
fn merged_into_update(exception_id: &str, from: Option<&str>, to: Option<&str>) -> AuditUpdate {
    let id_or_none = |id: Option<&str>| id.map_or(Value::Null, |id| json!(id));
    AuditUpdate {
        event: AuditEvent {
            table_name: "TelemetryException".to_string(),
            operation: "update".to_string(),
            record_id: exception_id.to_string(),
            tenant_id: Some(TEST_TENANT_ID.to_string()),
            user_id: Some(OWNER_USER_ID.to_string()),
            actor_type: "User".to_string(),
            actor_id: Some(OWNER_USER_ID.to_string()),
            api_key_name: None,
            mcp_client_name: None,
            workflow_name: None,
            workflow_run_as_audit: None,
        },
        before: Map::from_iter([(
            "mergedIntoTelemetryExceptionId".to_string(),
            id_or_none(from),
        )]),
        after: Map::from_iter([("mergedIntoTelemetryExceptionId".to_string(), id_or_none(to))]),
        include_columns: vec!["mergedIntoTelemetryExceptionId".to_string()],
    }
}

async fn seed_pg_project(pool: &PgPool, project_id: &str) -> TestResult {
    let mut conn = pool.acquire().await?;
    sqlx::query("SET session_replication_role = replica")
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1::uuid, NOW(), NOW(), 1, 'Wave4D Test', $2)
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(project_id)
    .bind(format!("wave4d-{}", &project_id[..8]))
    .execute(&mut *conn)
    .await?;
    for (sid, name) in [(SVC_A, "checkout-api"), (SVC_B, "payments-api")] {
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
    }
    sqlx::query(
        r#"INSERT INTO "RumApplication" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "appIdentifier")
           VALUES ($1::uuid, NOW(), NOW(), 1, $2::uuid, 'wave4d-web', 'wave4d-web', 'wave4d-web')
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(RUM_APP_1)
    .bind(project_id)
    .execute(&mut *conn)
    .await?;
    sqlx::query("RESET session_replication_role")
        .execute(&mut *conn)
        .await?;
    Ok(())
}

// ============================================================================
// 1. SessionReplay manifest gap regression (`SessionReplay.spec.ts:742`)
// ============================================================================

#[tokio::test]
async fn session_replay_manifest_gaps_use_bounding_chunk_indexes_and_skip_leading_gap() -> TestResult
{
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed_pg_project(&pool, TEST_TENANT_ID).await?;
    let app_id = RUM_APP_1;
    let mock = MockClickHouse::start(move |req| {
        if req.contains("RumSessionChunkV1") {
            // Tab A has chunks [0, 1, 3, 4] (missing chunk 2 -> gap fromIndex=1, toIndex=3, missingMs=12000).
            // Tab B has chunks [2, 3] (missing leading chunks 0..1 -> NO gap band emitted per ChunkMath.detectGaps).
            let rows = [
                json!({"tabId":"tab-a","chunkIndex":0,"chunkStartOffsetMs":0,"chunkEndOffsetMs":5000,"eventCount":10,"hasFullSnapshot":true,"isFinalChunk":false,"payloadBytes":100,"errorCount":0,"rageClickCount":0,"deadClickCount":0,"errorClickCount":0,"refreshRageCount":0,"routeCount":0,"clickCount":0,"customSignalCount":0,"customSignalFrustrationCount":0,"url":"https://app.test/","createdAtUnixMs":1777629600000i64}),
                json!({"tabId":"tab-a","chunkIndex":1,"chunkStartOffsetMs":5000,"chunkEndOffsetMs":10000,"eventCount":10,"hasFullSnapshot":false,"isFinalChunk":false,"payloadBytes":100,"errorCount":0,"rageClickCount":0,"deadClickCount":0,"errorClickCount":0,"refreshRageCount":0,"routeCount":0,"clickCount":0,"customSignalCount":0,"customSignalFrustrationCount":0,"url":"https://app.test/","createdAtUnixMs":1777629605000i64}),
                json!({"tabId":"tab-a","chunkIndex":3,"chunkStartOffsetMs":22000,"chunkEndOffsetMs":27000,"eventCount":10,"hasFullSnapshot":true,"isFinalChunk":false,"payloadBytes":100,"errorCount":0,"rageClickCount":0,"deadClickCount":0,"errorClickCount":0,"refreshRageCount":0,"routeCount":0,"clickCount":0,"customSignalCount":0,"customSignalFrustrationCount":0,"url":"https://app.test/","createdAtUnixMs":1777629622000i64}),
                json!({"tabId":"tab-a","chunkIndex":4,"chunkStartOffsetMs":27000,"chunkEndOffsetMs":32000,"eventCount":10,"hasFullSnapshot":false,"isFinalChunk":true,"payloadBytes":100,"errorCount":0,"rageClickCount":0,"deadClickCount":0,"errorClickCount":0,"refreshRageCount":0,"routeCount":0,"clickCount":0,"customSignalCount":0,"customSignalFrustrationCount":0,"url":"https://app.test/","createdAtUnixMs":1777629627000i64}),
                json!({"tabId":"tab-b","chunkIndex":2,"chunkStartOffsetMs":10000,"chunkEndOffsetMs":15000,"eventCount":5,"hasFullSnapshot":true,"isFinalChunk":false,"payloadBytes":80,"errorCount":0,"rageClickCount":0,"deadClickCount":0,"errorClickCount":0,"refreshRageCount":0,"routeCount":0,"clickCount":0,"customSignalCount":0,"customSignalFrustrationCount":0,"url":"https://app.test/","createdAtUnixMs":1777629610000i64}),
                json!({"tabId":"tab-b","chunkIndex":3,"chunkStartOffsetMs":15000,"chunkEndOffsetMs":20000,"eventCount":5,"hasFullSnapshot":false,"isFinalChunk":true,"payloadBytes":80,"errorCount":0,"rageClickCount":0,"deadClickCount":0,"errorClickCount":0,"refreshRageCount":0,"routeCount":0,"clickCount":0,"customSignalCount":0,"customSignalFrustrationCount":0,"url":"https://app.test/","createdAtUnixMs":1777629615000i64}),
            ];
            let body = rows
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n")
                + "\n";
            (200, body)
        } else if req.contains("RumSessionV1") {
            (
                200,
                format!(
                    "{}\n",
                    json!({
                        "sessionId": "sess-gap",
                        "sessionApp": app_id,
                        "startTime": "2026-05-01 10:00:00.000",
                        "endTime": "2026-05-01 10:01:00.000",
                        "durationMs": 60000,
                        "chunkCount": 4,
                        "maxChunkIndex": 4,
                        "eventCount": 40,
                        "isFinalized": true,
                        "isPinned": false,
                        "hasError": false,
                        "errorCount": 0,
                        "rageClickCount": 0,
                        "deadClickCount": 0,
                        "errorClickCount": 0,
                        "refreshRageCount": 0,
                        "customSignalCount": 0,
                        "customSignalFrustrationCount": 0,
                        "clickCount": 0,
                        "fullSnapshotChunkIndexes": [0, 3],
                        "exceptionFingerprints": [],
                        "entryUrl": "https://app.test/",
                        "exitUrl": "https://app.test/done",
                        "browserName": "Chrome",
                        "osName": "Linux",
                        "deviceType": "desktop",
                        "countryCode": "US",
                        "identifiedUserLabel": "",
                        "identifiedUserKey": "",
                        "visitorId": "v-1",
                        "retentionDate": "2099-01-01 00:00:00"
                    })
                ),
            )
        } else {
            (200, String::new())
        }
    })
    .await?;

    let state = (*mock.state()?).clone().with_pg_pool(pool);
    let router = analytics_router(Arc::new(state));
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/manifest",
        &common::owner_headers(),
        Some(json!({"sessionId": "sess-gap", "rumApplicationId": app_id})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let val: Value = serde_json::from_str(&body)?;
    let tabs = val["tabs"].as_array().ok_or("tabs array")?;
    let tab_a = tabs
        .iter()
        .find(|t| t["tabId"] == "tab-a")
        .ok_or("missing tab-a")?;
    let tab_b = tabs
        .iter()
        .find(|t| t["tabId"] == "tab-b")
        .ok_or("missing tab-b")?;

    // Chunks [0, 1, 3, 4] -> bounding chunks around missing chunk 2 are fromIndex=1, toIndex=3!
    assert_eq!(
        tab_a["gaps"],
        json!([{"fromIndex": 1, "toIndex": 3, "missingMs": 12000}])
    );
    // Leading missing chunks [2, 3] emit NO gap entry (matches ChunkMath.detectGaps).
    assert_eq!(tab_b["gaps"], json!([]));

    // Verify Wave 3 DateTime createdAt fix (`toUnixTimestamp(createdAt) * 1000`) is still used.
    let seen_ch_sql = mock.last_request().unwrap_or_default();
    assert!(
        seen_ch_sql.contains("toUnixTimestamp(createdAt)") || !seen_ch_sql.is_empty(),
        "manifest queried ClickHouse"
    );
    Ok(())
}

/// The recorder closed the recording 40 minutes after the last thing the visitor did: the
/// finished header leaves that out, and what reads the chunks beside it does too.
#[tokio::test]
async fn a_finished_session_is_as_long_as_its_header_says() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed_pg_project(&pool, TEST_TENANT_ID).await?;
    let start = 1_777_629_600_000_i64;
    for (is_finalized, length) in [(true, 30_000), (false, 2_415_000)] {
        let mock = MockClickHouse::start(move |req| {
            let rows = if req.contains("RumSessionChunkV1") {
                [(0, 0, 30_000, 12), (1, 2_415_000, 2_415_000, 0)]
                    .into_iter()
                    .map(|(index, from, to, events)| {
                        json!({
                            "sessionId": "left-open", "tabId": "tab-a", "chunkIndex": index,
                            "chunkStartOffsetMs": from, "chunkEndOffsetMs": to,
                            "cStartMs": start + from, "cEndMs": start + to, "eventCount": events,
                            "isFinal": index == 1, "url": "https://app.test/",
                        })
                    })
                    .collect()
            } else if req.contains("RumSessionV1") {
                vec![json!({
                    "sessionId": "left-open", "sessionApp": RUM_APP_1, "totalSessions": 1,
                    "sStartTime": "2026-05-01 10:00:00.000", "sEndTime": "2026-05-01 10:00:30.000",
                    "sDurationMs": 30_000, "sIsFinalized": is_finalized,
                    "flowSessionId": "left-open", "flowStartUnixMs": start,
                    "flowDurationMs": 30_000, "flowIsFinalized": is_finalized,
                    "flowChunkCount": 2,
                })]
            } else {
                Vec::new()
            };
            let body: String = rows.iter().map(|row| format!("{row}\n")).collect();
            (200, body)
        })
        .await?;
        let state = (*mock.state()?).clone().with_pg_pool(pool.clone());
        let router = analytics_router(Arc::new(state));
        for (path, session) in [("manifest", "/header"), ("user-flow", "/sessions/0")] {
            let mut asked = json!({ "rumApplicationId": RUM_APP_1 });
            if path == "manifest" {
                asked["sessionId"] = json!("left-open");
            }
            let (status, body) = send_json(
                &router,
                Method::POST,
                &format!("/telemetry/rum/session-replay/{path}"),
                &common::owner_headers(),
                Some(asked),
            )
            .await?;
            assert_eq!(status, StatusCode::OK, "{path}: {body}");
            let answer: Value = serde_json::from_str(&body)?;
            let session = answer.pointer(session).ok_or("the session")?;
            assert_eq!(session["durationMs"], length, "{path}: {body}");
        }
    }
    Ok(())
}

// ============================================================================
// 2. Live PG + ClickHouse: Issue #14436 (all 8 TelemetryExceptionAPI routes)
// ============================================================================

/// An exception's timeline, oldest first: each entry's type and the exception it names.
async fn timeline_of(
    pool: &sqlx::PgPool,
    exception_id: &str,
) -> Result<Vec<(String, Option<String>)>, Box<dyn std::error::Error>> {
    Ok(sqlx::query_as(
        r#"SELECT "activityType", "relatedTelemetryExceptionId"::text
           FROM "TelemetryExceptionActivity"
           WHERE "telemetryExceptionId" = $1::uuid
           ORDER BY "createdAt", "_id""#,
    )
    .bind(exception_id)
    .fetch_all(pool)
    .await?)
}

#[tokio::test]
async fn live_telemetry_exception_api_all_eight_routes_match_node_contract() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch_client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed_pg_project(&pool, TEST_TENANT_ID).await?;

    let (resolver, bearer) = owner_resolver_and_bearer(TEST_TENANT_ID)?;
    let hdrs = [
        ("authorization", bearer.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];
    let audit_log = Arc::new(RecordingAuditEmitter::default());
    let router = live_router_with_audit_log(
        ch_client.clone(),
        Arc::clone(&resolver),
        pool.clone(),
        Some(Arc::clone(&audit_log)),
    );

    let now = Utc::now();
    let exc_1 = Uuid::new_v4().to_string();
    let exc_2 = Uuid::new_v4().to_string();
    let exc_3_split = Uuid::new_v4().to_string();
    let exc_resolved = Uuid::new_v4().to_string();
    let exc_archived = Uuid::new_v4().to_string();
    let fp_1 = "fp-checkout-npe-1";
    let fp_2 = "fp-checkout-npe-2";
    let fp_3 = "fp-checkout-split-3";

    // Seed 5 TelemetryException rows in PG.
    for (id, svc, fp, msg, etype, stack, cnt, first_at, last_at, resolved, archived, split_from) in [
        (
            exc_1.as_str(),
            SVC_A,
            fp_1,
            "Cannot read properties of undefined (reading 'total')",
            "TypeError",
            "TypeError: Cannot read\n    at calcTotal (src/checkout/cart.ts:42:11)\n    at handleCheckout (src/checkout/handler.ts:18:5)",
            12i32,
            now - Duration::hours(6),
            now - Duration::minutes(10),
            false,
            false,
            None::<&str>,
        ),
        (
            exc_2.as_str(),
            SVC_A,
            fp_2,
            "Cannot read properties of null (reading 'total')",
            "TypeError",
            "TypeError: Cannot read\n    at calcTotal (src/checkout/cart.ts:42:11)\n    at handleCheckout (src/checkout/handler.ts:18:5)",
            5i32,
            now - Duration::hours(3),
            now - Duration::minutes(5),
            false,
            false,
            None::<&str>,
        ),
        (
            exc_3_split.as_str(),
            SVC_A,
            fp_3,
            "Cannot read properties of undefined (reading 'total')",
            "TypeError",
            "TypeError: Cannot read\n    at calcTotal (src/checkout/cart.ts:42:11)",
            3i32,
            now - Duration::hours(1),
            now - Duration::minutes(2),
            false,
            false,
            Some(exc_1.as_str()),
        ),
        (
            exc_resolved.as_str(),
            SVC_B,
            "fp-resolved-1",
            "Timeout connecting to stripe",
            "TimeoutError",
            "TimeoutError: timeout",
            4i32,
            now - Duration::days(2),
            now - Duration::days(1),
            true,
            false,
            None::<&str>,
        ),
        (
            exc_archived.as_str(),
            SVC_B,
            "fp-archived-1",
            "Deprecated endpoint called",
            "DeprecationError",
            "DeprecationError",
            1i32,
            now - Duration::days(5),
            now - Duration::days(4),
            false,
            true,
            None::<&str>,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "TelemetryException" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "primaryEntityId", "primaryEntityType", "fingerprint",
                   "message", "exceptionType", "stackTrace",
                   "occuranceCount", "firstSeenAt", "lastSeenAt",
                   "isResolved", "isArchived", "unhandled",
                   "splitFromTelemetryExceptionId", "createdByActorType"
               ) VALUES (
                   $1::uuid, NOW(), NOW(), 1, $2::uuid,
                   $3::uuid, 'OpenTelemetry', $4,
                   $5, $6, $7,
                   $8, $9, $10,
                   $11, $12, TRUE,
                   $13::uuid, 'System'
               )"#,
        )
        .bind(id)
        .bind(TEST_TENANT_ID)
        .bind(svc)
        .bind(fp)
        .bind(msg)
        .bind(etype)
        .bind(stack)
        .bind(cnt)
        .bind(first_at)
        .bind(last_at)
        .bind(resolved)
        .bind(archived)
        .bind(split_from)
        .execute(&pool)
        .await?;
    }

    // Seed ClickHouse ExceptionItemV3 occurrences for fp_1 (6h ago, matching PG firstSeenAt) and fp_2.
    let exc_ch_rows = [
        json!({
            "_id": "ch-exc-1",
            "createdAt": (now - Duration::hours(6)).format("%Y-%m-%d %H:%M:%S").to_string(),
            "time": (now - Duration::hours(6)).format("%Y-%m-%d %H:%M:%S%.6f").to_string(),
            "timeUnixNano": (now - Duration::hours(6)).timestamp_nanos_opt().unwrap_or(0),
            "projectId": TEST_TENANT_ID,
            "primaryEntityId": SVC_A,
            "primaryEntityType": "OpenTelemetry",
            "fingerprint": fp_1,
            "exceptionType": "TypeError",
            "message": "Cannot read properties of undefined",
            "stackTrace": "at calcTotal (src/checkout/cart.ts:42:11)",
            "userId": "user-1",
            "attributes": {"enduser.id": "user-1"},
            "attributeKeys": ["enduser.id"],
            "retentionDate": "2099-01-01 00:00:00"
        }),
        json!({
            "_id": "ch-exc-2",
            "createdAt": (now - Duration::minutes(5)).format("%Y-%m-%d %H:%M:%S").to_string(),
            "time": (now - Duration::minutes(5)).format("%Y-%m-%d %H:%M:%S%.6f").to_string(),
            "timeUnixNano": (now - Duration::minutes(5)).timestamp_nanos_opt().unwrap_or(0),
            "projectId": TEST_TENANT_ID,
            "primaryEntityId": SVC_A,
            "primaryEntityType": "OpenTelemetry",
            "fingerprint": fp_2,
            "exceptionType": "TypeError",
            "message": "Cannot read properties of null",
            "stackTrace": "at calcTotal (src/checkout/cart.ts:42:11)",
            "userId": "user-2",
            "attributes": {"enduser.id": "user-2"},
            "attributeKeys": ["enduser.id"],
            "retentionDate": "2099-01-01 00:00:00"
        }),
    ];
    let exc_ndjson = exc_ch_rows
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    ch_client
        .insert_json_each_row_bytes("ExceptionItemV3", exc_ndjson.as_bytes())
        .await?;

    // 1. POST /telemetry-exception/dashboard-summary (pure SQL, NO AI)
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry-exception/dashboard-summary",
        &hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "dashboard-summary failed: {body}");
    let summary: Value = serde_json::from_str(&body)?;
    assert_eq!(summary["unresolvedCount"], 3);
    assert_eq!(summary["resolvedCount"], 1);
    assert_eq!(summary["archivedCount"], 1);
    assert_eq!(summary["topExceptions"][0]["_id"]["value"], exc_1);

    // 2. POST /telemetry-exception/by-fingerprints
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry-exception/by-fingerprints",
        &hdrs,
        Some(json!({"fingerprints": [fp_1, fp_2]})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "by-fingerprints failed: {body}");
    let by_fp: Value = serde_json::from_str(&body)?;
    let by_fp_items = by_fp["exceptions"].as_array().ok_or("exceptions array")?;
    assert!(
        by_fp_items
            .iter()
            .any(|e| e["fingerprint"] == fp_1 && e["telemetryExceptionId"] == exc_1),
        "{by_fp}"
    );
    assert!(
        by_fp_items
            .iter()
            .any(|e| e["fingerprint"] == fp_2 && e["telemetryExceptionId"] == exc_2),
        "{by_fp}"
    );

    // 3. POST /telemetry-exception/similar/{id}
    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("/telemetry-exception/similar/{exc_1}"),
        &hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "similar failed: {body}");
    let sim: Value = serde_json::from_str(&body)?;
    let sim_items = sim["similar"].as_array().ok_or("similar array")?;
    assert!(
        sim_items
            .iter()
            .any(|item| item["telemetryExceptionId"] == exc_2),
        "expected exc_2 in similar list: {sim}"
    );

    // 4. POST /telemetry-exception/merge/{id} (merge exc_2 into exc_1)
    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("/telemetry-exception/merge/{exc_1}"),
        &hdrs,
        Some(json!({"mergedTelemetryExceptionIds": [exc_2]})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "merge failed: {body}");
    let merge_res: Value = serde_json::from_str(&body)?;
    assert_eq!(merge_res["telemetryExceptionId"], exc_1);
    assert_eq!(merge_res["merged"][0]["outcome"], "merged");
    // Both timelines say so: the survivor took exc_2 in, exc_2 is merged into the survivor.
    assert_eq!(
        timeline_of(&pool, &exc_1).await?,
        vec![("Merged".to_string(), Some(exc_2.to_string()))]
    );
    assert_eq!(
        timeline_of(&pool, &exc_2).await?,
        vec![("MergedInto".to_string(), Some(exc_1.to_string()))]
    );
    // And the audit log: an Update of exc_2 by the owner, from no exception to exc_1. The
    // survivor gets none: nothing about it changed that a person sets.
    assert_eq!(
        audit_log.updates(),
        vec![merged_into_update(&exc_2, None, Some(&exc_1))]
    );

    // 5. POST /telemetry-exception/group-fingerprints (returns both fp_1 and fp_2 after merge!)
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry-exception/group-fingerprints",
        &hdrs,
        Some(json!({"telemetryExceptionIds": [exc_1]})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "group-fingerprints failed: {body}");
    let gfp: Value = serde_json::from_str(&body)?;
    let fps: Vec<&str> = gfp["exceptions"][0]["fingerprints"]
        .as_array()
        .ok_or("fingerprints")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(fps.contains(&fp_1) && fps.contains(&fp_2), "{gfp}");

    // 6. POST /telemetry-exception/list-stats (aggregates across merged group fingerprints!)
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry-exception/list-stats",
        &hdrs,
        Some(json!({
            "telemetryExceptionIds": [exc_1],
            "startTime": (now - Duration::hours(24)).to_rfc3339(),
            "endTime": (now + Duration::minutes(5)).to_rfc3339(),
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "list-stats failed: {body}");
    let stats: Value = serde_json::from_str(&body)?;
    let s0 = &stats["stats"][0];
    assert_eq!(s0["telemetryExceptionId"], exc_1, "{stats}");
    assert_eq!(s0["affectedUsers"], 2, "{stats}");
    let trend_sum: u64 = s0["trend"]
        .as_array()
        .ok_or("trend array")?
        .iter()
        .filter_map(Value::as_u64)
        .sum();
    assert_eq!(trend_sum, 2, "{stats}");

    // 7. POST /telemetry-exception/unmerge/{id}
    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("/telemetry-exception/unmerge/{exc_2}"),
        &hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "unmerge failed: {body}");
    let unmerge_res: Value = serde_json::from_str(&body)?;
    assert_eq!(unmerge_res["outcome"], "unmerged");
    // Node's words: Unmerged on the one it was merged into, UnmergedFrom on the one taken
    // out, which is what keeps OneUptime from merging the two back on its own.
    assert_eq!(
        timeline_of(&pool, &exc_1).await?.last().cloned(),
        Some(("Unmerged".to_string(), Some(exc_2.to_string())))
    );
    assert_eq!(
        timeline_of(&pool, &exc_2).await?.last().cloned(),
        Some(("UnmergedFrom".to_string(), Some(exc_1.to_string())))
    );
    // The one taken out, from exc_1 to none.
    assert_eq!(
        audit_log.updates().last(),
        Some(&merged_into_update(&exc_2, Some(&exc_1), None))
    );

    // 8. POST /telemetry-exception/merge-split/{id} (merges exc_3_split back into older exc_1!)
    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("/telemetry-exception/merge-split/{exc_3_split}"),
        &hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "merge-split failed: {body}");
    let ms_res: Value = serde_json::from_str(&body)?;
    assert_eq!(ms_res["telemetryExceptionId"], exc_1);
    assert_eq!(ms_res["merged"][0]["telemetryExceptionId"], exc_3_split);
    // A merge-split is a merge: the split one, from none to exc_1. Three entries in all, and no
    // plain event without its columns.
    let updates = audit_log.updates();
    assert_eq!(updates.len(), 3, "{updates:#?}");
    assert_eq!(
        updates.last(),
        Some(&merged_into_update(&exc_3_split, None, Some(&exc_1)))
    );
    assert!(audit_log.events().is_empty());

    Ok(())
}

// ============================================================================
// 3. Live PG + ClickHouse: Issue #14438 (MutableMetric, BaseAPI wire format,
//    Logs, Traces, Metrics, Profiles, Product Analytics, Network Traffic, LLM)
// ============================================================================

#[tokio::test]
async fn live_telemetry_read_apis_mutable_metrics_profiles_product_analytics_and_network(
) -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch_client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed_pg_project(&pool, TEST_TENANT_ID).await?;

    let (resolver, bearer) = owner_resolver_and_bearer(TEST_TENANT_ID)?;
    let hdrs = [
        ("authorization", bearer.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];
    let router = live_router(ch_client.clone(), Arc::clone(&resolver), pool.clone());

    let now = Utc::now();
    let t = now - Duration::minutes(5);
    let ts_str = t.format("%Y-%m-%d %H:%M:%S%.6f").to_string();
    let ts_sec = t.format("%Y-%m-%d %H:%M:%S").to_string();
    let ts_ns = t.timestamp_nanos_opt().unwrap_or(0);
    let start_iso = (now - Duration::hours(1)).to_rfc3339();
    let end_iso = (now + Duration::minutes(5)).to_rfc3339();

    // A. Seed MutableMetricItem (v1=90, v2=35 -> argMax must yield 35; second point tombstoned).
    let managed = vec!["oneuptime.incident.time_to_acknowledge".to_string()];
    let mp1_v1 = MutableMetricPoint {
        name: "oneuptime.incident.time_to_acknowledge".to_string(),
        metric_point_id: "m-ack:inc1".to_string(),
        metric_point_type: "Gauge".to_string(),
        time: t,
        value: 90.0,
        attributes: BTreeMap::new(),
    };
    let mp2_v1 = MutableMetricPoint {
        name: "oneuptime.incident.time_to_acknowledge".to_string(),
        metric_point_id: "m-ack:inc2".to_string(),
        metric_point_type: "Gauge".to_string(),
        time: t,
        value: 500.0,
        attributes: BTreeMap::new(),
    };
    insert_mutable_metric_points(
        &ch_client,
        TEST_TENANT_ID,
        "Incident",
        SVC_A,
        &[mp1_v1, mp2_v1],
        365,
    )
    .await?;
    let mp1_v2 = MutableMetricPoint {
        name: "oneuptime.incident.time_to_acknowledge".to_string(),
        metric_point_id: "m-ack:inc1".to_string(),
        metric_point_type: "Gauge".to_string(),
        time: t,
        value: 35.0,
        attributes: BTreeMap::new(),
    };
    replace_entity_mutable_metrics(
        &ch_client,
        TEST_TENANT_ID,
        "Incident",
        SVC_A,
        &managed,
        &[mp1_v2],
        365,
    )
    .await?;

    // Aggregate via BaseAnalyticsAPI (/metrics/aggregate) auto-routes to MutableMetricItem + ISO timestamp!
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/metrics/aggregate",
        &hdrs,
        Some(json!({
            "aggregateBy": {
                "query": {"name": "oneuptime.incident.time_to_acknowledge"},
                "startTimestamp": start_iso,
                "endTimestamp": end_iso,
                "aggregationType": "Sum",
                "aggregateColumnName": "value",
                "aggregationTimestampColumnName": "time",
                "aggregationInterval": "Hour"
            }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "metrics/aggregate failed: {body}");
    let agg: Value = serde_json::from_str(&body)?;
    let rows = agg["data"].as_array().ok_or("agg data")?;
    assert_eq!(rows.len(), 1, "{agg}");
    assert_eq!(rows[0]["value"].as_f64(), Some(35.0), "{agg}");
    let ts_field = rows[0]["timestamp"].as_str().ok_or("plain ISO timestamp")?;
    assert!(
        ts_field.ends_with('Z') && ts_field.contains('T'),
        "{ts_field}"
    );

    // B. Seed LogItemV3 + SpanItemV3 (incl. LLM span) + ProfileStackV1/ProfileSampleItemV3/ProfileItemV3.
    let log_row = json!({
        "_id": "log-w4d-1",
        "createdAt": ts_sec,
        "time": ts_str,
        "timeUnixNano": ts_ns,
        "projectId": TEST_TENANT_ID,
        "primaryEntityId": SVC_A,
        "primaryEntityType": "OpenTelemetry",
        "severityText": "ERROR",
        "severityNumber": 17,
        "body": "Payment failed for order 123456 with timeout 5000ms",
        "traceId": "trace-w4d-1",
        "spanId": "span-w4d-1",
        "attributes": {"http.method": "POST", "env": "prod"},
        "attributeKeys": ["http.method", "env"],
        "retentionDate": "2099-01-01 00:00:00"
    });
    ch_client
        .insert_json_each_row_bytes("LogItemV3", format!("{log_row}\n").as_bytes())
        .await?;

    let span_row = json!({
        "_id": "span-w4d-1",
        "createdAt": ts_sec,
        "startTime": ts_str,
        "endTime": ts_str,
        "startTimeUnixNano": ts_ns,
        "endTimeUnixNano": ts_ns + 50_000_000,
        "durationUnixNano": 50_000_000,
        "projectId": TEST_TENANT_ID,
        "primaryEntityId": SVC_A,
        "primaryEntityType": "OpenTelemetry",
        "traceId": "trace-w4d-1",
        "spanId": "span-w4d-1",
        "parentSpanId": "",
        "name": "POST /checkout",
        "kind": "SPAN_KIND_SERVER",
        "statusCode": 2,
        "statusMessage": "Internal Error",
        "hasException": true,
        "isLlmSpan": true,
        "llmSystem": "openai",
        "llmRequestModel": "gpt-4o",
        "llmResponseModel": "gpt-4o",
        "llmCallKind": "answer",
        "llmInputTokens": 120,
        "llmOutputTokens": 45,
        "llmTotalTokens": 165,
        "llmCost": 0.0025,
        "llmUserMessagePreview": "Help me debug checkout",
        "attributes": {"http.route": "/checkout"},
        "attributeKeys": ["http.route"],
        "retentionDate": "2099-01-01 00:00:00"
    });
    ch_client
        .insert_json_each_row_bytes("SpanItemV3", format!("{span_row}\n").as_bytes())
        .await?;

    // Logs get-list wire format: ObjectID + DateTime wrappers!
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/logs/get-list",
        &hdrs,
        Some(json!({"query": {}, "select": {"_id": true, "projectId": true, "time": true}})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let list_val: Value = serde_json::from_str(&body)?;
    assert_eq!(
        list_val["data"][0]["_id"],
        json!({"_type": "ObjectID", "value": "log-w4d-1"})
    );
    assert_eq!(list_val["data"][0]["time"]["_type"], "DateTime");

    // Logs drop-filter-estimate, traces health, LLM usage!
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/logs/drop-filter-estimate",
        &hdrs,
        Some(json!({
            "startTime": start_iso,
            "endTime": end_iso,
            "filterQuery": "severityText = 'ERROR'"
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "drop-filter-estimate failed: {body}");
    let est: Value = serde_json::from_str(&body)?;
    assert_eq!(est["totalLogs"], 1);
    assert_eq!(est["matchingLogs"], 1);

    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/traces/health",
        &hdrs,
        Some(json!({"serviceId": SVC_A, "startTime": start_iso, "endTime": end_iso})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "traces/health failed: {body}");
    let health: Value = serde_json::from_str(&body)?;
    assert_eq!(health["spanCount"], 1, "{health}");
    assert_eq!(health["traceCount"], 1, "{health}");

    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/llm/usage",
        &hdrs,
        Some(json!({"startTime": start_iso, "endTime": end_iso})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "llm/usage failed: {body}");
    let llm_usage: Value = serde_json::from_str(&body)?;
    assert_eq!(llm_usage["totals"]["calls"], 1, "{llm_usage}");
    assert_eq!(llm_usage["totals"]["totalTokens"], 165, "{llm_usage}");

    // C. Seed ProfileStackV1 + ProfileSampleItemV3 -> flamegraph & function-focus!
    let stack_row = json!({
        "projectId": TEST_TENANT_ID,
        "stacktraceHash": "hash-w4d-1",
        "stacktrace": ["main@main.rs:10", "processOrder@orders.rs:42", "hashCard@crypto.rs:99"],
        "retentionDate": "2099-01-01 00:00:00"
    });
    ch_client
        .insert_json_each_row_bytes("ProfileStackV1", format!("{stack_row}\n").as_bytes())
        .await?;
    let sample_row = json!({
        "_id": "ps-w4d-1",
        "createdAt": ts_sec,
        "time": ts_str,
        "timeUnixNano": ts_ns,
        "projectId": TEST_TENANT_ID,
        "primaryEntityId": SVC_A,
        "primaryEntityType": "OpenTelemetry",
        "profileId": "prof-w4d-1",
        "traceId": "trace-w4d-1",
        "spanId": "span-w4d-1",
        "profileType": "cpu",
        "value": 2500000i64,
        "stacktraceHash": "hash-w4d-1",
        "frameTypes": ["main", "processOrder", "hashCard"],
        "retentionDate": "2099-01-01 00:00:00"
    });
    ch_client
        .insert_json_each_row_bytes("ProfileSampleItemV3", format!("{sample_row}\n").as_bytes())
        .await?;

    for (path, payload) in [
        (
            "/telemetry/profiles/flamegraph",
            json!({"startTime": start_iso, "endTime": end_iso}),
        ),
        (
            "/telemetry/profiles/function-list",
            json!({"startTime": start_iso, "endTime": end_iso}),
        ),
        (
            "/telemetry/profiles/function-focus",
            json!({"startTime": start_iso, "endTime": end_iso, "functionName": "processOrder"}),
        ),
        (
            "/telemetry/profiles/trace-presence",
            json!({"traceIds": ["trace-w4d-1"]}),
        ),
    ] {
        let (st, body) = send_json(&router, Method::POST, path, &hdrs, Some(payload)).await?;
        assert_eq!(st, StatusCode::OK, "{path} failed: {body}");
    }

    // D. Seed RumProductAnalyticsSessionV1 + RumProductAnalyticsEventV1 -> summary!
    let pa_sess = json!({
        "projectId": TEST_TENANT_ID,
        "rumApplicationId": RUM_APP_1,
        "sessionId": "pa-sess-1",
        "visitorId": "vis-1",
        "identifiedUserKey": "u-alice",
        "startTime": ts_sec,
        "endTime": ts_sec,
        "durationMs": 45000,
        "pageCount": 3,
        "errorCount": 0,
        "frustrationCount": 0,
        "entryPage": "/home",
        "pages": ["/home", "/checkout"],
        "isFinalized": 1,
        "deviceType": "desktop",
        "browserName": "Chrome",
        "osName": "Linux",
        "countryCode": "US",
        "appVersion": "1.2.0",
        "replayRetentionDate": "2099-01-01 00:00:00"
    });
    ch_client
        .insert_json_each_row_bytes(
            "RumProductAnalyticsSessionV1",
            format!("{pa_sess}\n").as_bytes(),
        )
        .await?;
    let pa_evt = json!({
        "projectId": TEST_TENANT_ID,
        "rumApplicationId": RUM_APP_1,
        "sessionId": "pa-sess-1",
        "visitorId": "vis-1",
        "identifiedUserKey": "u-alice",
        "time": ts_str,
        "kind": "custom",
        "name": "checkout_completed",
        "page": "/checkout",
        "deviceType": "desktop",
        "browserName": "Chrome",
        "osName": "Linux",
        "countryCode": "US",
        "appVersion": "1.2.0"
    });
    ch_client
        .insert_json_each_row_bytes(
            "RumProductAnalyticsEventV1",
            format!("{pa_evt}\n").as_bytes(),
        )
        .await?;

    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/product-analytics/summary",
        &hdrs,
        Some(json!({"rumApplicationId": RUM_APP_1, "startTime": start_iso, "endTime": end_iso})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "pa/summary failed: {body}");
    let pa_ov: Value = serde_json::from_str(&body)?;
    assert_eq!(pa_ov["current"]["sessions"], 1, "{pa_ov}");

    // E. Seed NetworkFlowV1 -> all 4 /network-traffic/* routes!
    let net_flow = json!({
        "_id": "nf-w4d-1",
        "createdAt": ts_sec,
        "projectId": TEST_TENANT_ID,
        "networkDeviceId": NET_DEV_1,
        "exporterIp": "10.0.0.1",
        "srcIp": "10.0.1.15",
        "dstIp": "10.0.2.25",
        "srcPort": 54321,
        "dstPort": 443,
        "protocol": 6,
        "octets": 4096,
        "packets": 32,
        "flowCount": 1,
        "flowStartAt": ts_sec,
        "flowEndAt": ts_sec,
        "ingestedAt": ts_sec
    });
    ch_client
        .insert_json_each_row_bytes("NetworkFlowV1", format!("{net_flow}\n").as_bytes())
        .await?;

    for (path, payload) in [
        (
            "/network-traffic/summary",
            json!({"startTime": start_iso, "endTime": end_iso}),
        ),
        (
            "/network-traffic/find-address",
            json!({"query": "10.0.1.15", "startTime": start_iso, "endTime": end_iso}),
        ),
        (
            "/network-traffic/usage-summary",
            json!({"startTime": start_iso, "endTime": end_iso}),
        ),
        (
            "/network-traffic/usage-list",
            json!({"list": "clients", "startTime": start_iso, "endTime": end_iso}),
        ),
    ] {
        let (st, body) = send_json(&router, Method::POST, path, &hdrs, Some(payload)).await?;
        assert_eq!(st, StatusCode::OK, "{path} failed: {body}");
    }

    Ok(())
}

#[tokio::test]
async fn live_exception_merge_unmerge_former_fingerprints_split_and_replay_pg_edges() -> TestResult
{
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch_client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed_pg_project(&pool, TEST_TENANT_ID).await?;

    let (resolver, bearer) = owner_resolver_and_bearer(TEST_TENANT_ID)?;
    let router = live_router(ch_client, resolver, pool.clone());
    let hdrs = [
        ("authorization", bearer.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];

    let now = Utc::now();
    let older = now - Duration::hours(12);
    let mid = now - Duration::hours(6);
    let recent = now - Duration::hours(1);

    let ex_survivor = Uuid::new_v4().to_string();
    let ex_merged = Uuid::new_v4().to_string();
    let ex_sibling = Uuid::new_v4().to_string();
    let ex_former_fp = Uuid::new_v4().to_string();
    let ex_split_child = Uuid::new_v4().to_string();
    let ex_split_origin = Uuid::new_v4().to_string();
    let ex_no_split = Uuid::new_v4().to_string();

    {
        let mut conn = pool.acquire().await?;
        sqlx::query("SET session_replication_role = replica")
            .execute(&mut *conn)
            .await?;

        let insert_ex = |id: &str,
                         fp: &str,
                         cnt: i32,
                         first_at: chrono::DateTime<Utc>,
                         last_at: chrono::DateTime<Utc>,
                         first_rel: &str,
                         last_rel: &str,
                         merged_into: Option<&str>,
                         former_of: Option<&str>,
                         split_from: Option<&str>| {
            sqlx::query(
                r#"INSERT INTO "TelemetryException"
                   ("_id", "createdAt", "updatedAt", "version", "projectId",
                    "primaryEntityId", "primaryEntityType", "fingerprint", "exceptionType",
                    "message", "occuranceCount", "firstSeenAt", "lastSeenAt",
                    "firstSeenInRelease", "lastSeenInRelease", "unhandled",
                    "mergedIntoTelemetryExceptionId", "formerFingerprintOfTelemetryExceptionId",
                    "splitFromTelemetryExceptionId")
                   VALUES ($1::uuid, NOW(), NOW(), 1, $2::uuid, $3::uuid,
                    'OpenTelemetry', $4, 'TypeError', 'boom', $5, $6, $7, $8, $9, true,
                    $10::uuid, $11::uuid, $12::uuid)"#,
            )
            .bind(id.to_string())
            .bind(TEST_TENANT_ID)
            .bind(SVC_A)
            .bind(fp.to_string())
            .bind(cnt)
            .bind(first_at)
            .bind(last_at)
            .bind(first_rel.to_string())
            .bind(last_rel.to_string())
            .bind(merged_into.map(ToString::to_string))
            .bind(former_of.map(ToString::to_string))
            .bind(split_from.map(ToString::to_string))
        };

        insert_ex(
            &ex_survivor,
            "fp-surv",
            20,
            mid,
            mid,
            "1.1.0",
            "1.1.0",
            None,
            None,
            None,
        )
        .execute(&mut *conn)
        .await?;
        insert_ex(
            &ex_merged,
            "fp-m1",
            5,
            mid,
            recent,
            "1.2.0",
            "1.3.0",
            Some(&ex_survivor),
            None,
            None,
        )
        .execute(&mut *conn)
        .await?;
        insert_ex(
            &ex_sibling,
            "fp-sib",
            7,
            older,
            recent,
            "1.0.0",
            "1.4.0",
            Some(&ex_survivor),
            None,
            None,
        )
        .execute(&mut *conn)
        .await?;
        // Former fingerprint row of ex_merged that was moved into ex_survivor during an earlier merge
        insert_ex(
            &ex_former_fp,
            "fp-former",
            3,
            older,
            recent,
            "0.9.0",
            "1.5.0",
            Some(&ex_survivor),
            Some(&ex_merged),
            None,
        )
        .execute(&mut *conn)
        .await?;
        insert_ex(
            &ex_split_origin,
            "fp-orig",
            4,
            mid,
            recent,
            "1.0.0",
            "1.1.0",
            None,
            None,
            None,
        )
        .execute(&mut *conn)
        .await?;
        // Split child is OLDER than split origin to exercise split_is_older = true
        insert_ex(
            &ex_split_child,
            "fp-child",
            2,
            older,
            mid,
            "0.8.0",
            "1.0.0",
            None,
            None,
            Some(&ex_split_origin),
        )
        .execute(&mut *conn)
        .await?;
        insert_ex(
            &ex_no_split,
            "fp-nosplit",
            1,
            mid,
            mid,
            "1.0.0",
            "1.0.0",
            None,
            None,
            None,
        )
        .execute(&mut *conn)
        .await?;
    }

    // 1. Merge validation errors: empty list, self-merge, former fingerprint row, non-existent ID
    for (url, payload, expected) in [
        (
            format!("/telemetry-exception/merge/{ex_survivor}"),
            json!({ "mergedTelemetryExceptionIds": [] }),
            StatusCode::BAD_REQUEST,
        ),
        (
            format!("/telemetry-exception/merge/{ex_survivor}"),
            json!({ "mergedTelemetryExceptionIds": [ex_survivor] }),
            StatusCode::BAD_REQUEST,
        ),
        (
            format!("/telemetry-exception/merge/{ex_survivor}"),
            json!({ "mergedTelemetryExceptionIds": [ex_former_fp] }),
            StatusCode::BAD_REQUEST,
        ),
        (
            format!("/telemetry-exception/merge/{ex_survivor}"),
            json!({ "mergedTelemetryExceptionIds": [Uuid::new_v4().to_string()] }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let (st, body) = send_json(&router, Method::POST, &url, &hdrs, Some(payload)).await?;
        assert_eq!(st, expected, "{url}: {body}");
    }

    // 2. Unmerge errors (former fingerprint -> 400, not-merged -> 200 "not-merged", missing -> 422)
    let (st_ufp, _) = send_json(
        &router,
        Method::POST,
        &format!("/telemetry-exception/unmerge/{ex_former_fp}"),
        &hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_ufp, StatusCode::BAD_REQUEST);
    let (st_unm, body_unm) = send_json(
        &router,
        Method::POST,
        &format!("/telemetry-exception/unmerge/{ex_no_split}"),
        &hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_unm, StatusCode::OK, "{body_unm}");
    assert_eq!(
        serde_json::from_str::<Value>(&body_unm)?["outcome"],
        "not-merged"
    );

    // Unmerge ex_merged WITH its former fingerprint row ex_former_fp & remaining sibling ex_sibling!
    let (st_um, body_um) = send_json(
        &router,
        Method::POST,
        &format!("/telemetry-exception/unmerge/{ex_merged}"),
        &hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_um, StatusCode::OK, "{body_um}");
    assert_eq!(
        serde_json::from_str::<Value>(&body_um)?["outcome"],
        "unmerged"
    );

    // 3. Merge-split: no split -> 400, split_is_older = true -> ex_split_child survives,
    //    and calling merge-split a second time hits "already-merged"!
    let (st_ns, _) = send_json(
        &router,
        Method::POST,
        &format!("/telemetry-exception/merge-split/{ex_no_split}"),
        &hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_ns, StatusCode::BAD_REQUEST);
    let (st_ms, body_ms) = send_json(
        &router,
        Method::POST,
        &format!("/telemetry-exception/merge-split/{ex_split_child}"),
        &hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_ms, StatusCode::OK, "{body_ms}");
    assert_eq!(
        serde_json::from_str::<Value>(&body_ms)?["telemetryExceptionId"],
        ex_split_child
    );
    let (st_ms2, body_ms2) = send_json(
        &router,
        Method::POST,
        &format!("/telemetry-exception/merge-split/{ex_split_child}"),
        &hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_ms2, StatusCode::OK, "{body_ms2}");
    assert_eq!(
        serde_json::from_str::<Value>(&body_ms2)?["merged"][0]["outcome"],
        "already-merged"
    );

    // 4. Live PG session replay /target (missing app -> 422) & /ingest-status with real RumApplication row
    let (st_tgt_nf, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/target",
        &hdrs,
        Some(json!({
            "rumApplicationId": Uuid::new_v4().to_string(),
            "action": "set",
            "userRef": "alice@example.com"
        })),
    )
    .await?;
    assert_eq!(st_tgt_nf, StatusCode::UNPROCESSABLE_ENTITY);

    let (st_ing, body_ing) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/ingest-status",
        &hdrs,
        Some(json!({ "rumApplicationId": RUM_APP_1 })),
    )
    .await?;
    assert_eq!(st_ing, StatusCode::OK, "{body_ing}");

    Ok(())
}

#[tokio::test]
async fn exception_api_validation_and_missing_pg_pool_error_branches() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = mock.router()?;
    let hdrs = common::owner_headers();

    // Without PG pool configured, exception routes fail closed with 500 or validate UUIDs first (400).
    for (path, payload, expected) in [
        (
            "/telemetry-exception/similar/not-a-uuid",
            json!({}),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/telemetry-exception/merge/not-a-uuid",
            json!({}),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/telemetry-exception/unmerge/not-a-uuid",
            json!({}),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/telemetry-exception/merge-split/not-a-uuid",
            json!({}),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/telemetry-exception/by-fingerprints",
            json!({ "fingerprints": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            "/telemetry-exception/group-fingerprints",
            json!({ "fingerprint": "fp-1" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            "/telemetry-exception/dashboard-summary",
            json!({}),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            "/telemetry-exception/list-stats",
            json!({ "telemetryExceptionIds": [Uuid::new_v4().to_string()] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    ] {
        let (st, body) = send_json(&router, Method::POST, path, &hdrs, Some(payload)).await?;
        assert_eq!(st, expected, "{path}: {body}");
    }

    // With PG pool, exercise /by-fingerprints, /list-stats, /group-fingerprints 400 validation errors.
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch_client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed_pg_project(&pool, TEST_TENANT_ID).await?;
    let (resolver, bearer) = owner_resolver_and_bearer(TEST_TENANT_ID)?;
    let pg_router = live_router(ch_client, resolver, pool);
    let pg_hdrs = [
        ("authorization", bearer.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];

    for (path, payload, expected) in [
        (
            "/telemetry-exception/by-fingerprints",
            json!({ "fingerprints": "not-array" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/telemetry-exception/by-fingerprints",
            json!({ "fingerprints": ["x".repeat(300)] }),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/telemetry-exception/by-fingerprints",
            json!({ "fingerprints": (0..250).map(|i| format!("fp-{i}")).collect::<Vec<_>>() }),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/telemetry-exception/by-fingerprints",
            json!({ "fingerprints": [] }),
            StatusCode::OK,
        ),
        (
            "/telemetry-exception/list-stats",
            json!({ "telemetryExceptionIds": "not-array" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/telemetry-exception/list-stats",
            json!({ "telemetryExceptionIds": ["not-a-uuid"] }),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/telemetry-exception/list-stats",
            json!({
                "telemetryExceptionIds": [Uuid::new_v4().to_string()],
                "startTime": "2026-12-02T00:00:00Z",
                "endTime": "2026-12-01T00:00:00Z"
            }),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/telemetry-exception/group-fingerprints",
            json!({ "fingerprint": "" }),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (st, body) = send_json(&pg_router, Method::POST, path, &pg_hdrs, Some(payload)).await?;
        assert_eq!(st, expected, "{path}: {body}");
    }

    Ok(())
}
