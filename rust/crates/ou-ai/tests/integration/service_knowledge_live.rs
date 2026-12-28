//! What OneUptime AI learned about a service (`GET /api/service-knowledge/:serviceId`, Node's
//! `ServiceKnowledgeAPI`) over live PostgreSQL: the summary the service page's card reads
//! (`Types/AI/ServiceKnowledgeSummary.ts`), from the service's resolved incidents and alerts -
//! linked to it or raised by its monitor - read with the viewer's own permissions.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use ou_ai::service_knowledge::{
    build_service_knowledge_router, ServiceKnowledgeState, SERVICE_ID_REFUSED_MESSAGE,
    SERVICE_NOT_FOUND_MESSAGE,
};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::{
    PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJ: &str = "5e2a0000-0000-4000-8000-000000000001";
const OWNER: &str = "5e2a0000-0000-4000-8000-0000000000a1";
const OUTSIDER: &str = "5e2a0000-0000-4000-8000-0000000000a4";
const SERVICE: &str = "5e2a0000-0000-4000-8000-0000000000b1";
const OTHER_SERVICE: &str = "5e2a0000-0000-4000-8000-0000000000b2";
const MONITOR: &str = "5e2a0000-0000-4000-8000-0000000000b3";
const INC_A: &str = "5e2a0000-0000-4000-8000-0000000000c1";
const INC_B: &str = "5e2a0000-0000-4000-8000-0000000000c2";
const INC_C: &str = "5e2a0000-0000-4000-8000-0000000000c3";
const INC_PRIVATE: &str = "5e2a0000-0000-4000-8000-0000000000c4";
const INC_OPEN: &str = "5e2a0000-0000-4000-8000-0000000000c5";
const INC_OTHER: &str = "5e2a0000-0000-4000-8000-0000000000c6";
const INC_NOTHING: &str = "5e2a0000-0000-4000-8000-0000000000c7";
const ALERT_A: &str = "5e2a0000-0000-4000-8000-0000000000d1";
const SECRET: &str = "service-knowledge-live-secret";

struct Harness {
    _db: TestPgDatabase,
    pool: PgPool,
    app: Router,
    owner: String,
    outsider: String,
}

async fn seed(pool: &PgPool) -> TestResult {
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version", "createdAt", "updatedAt")
           VALUES ('{OWNER}', 'Ada Owner', 'ada@example.com', 'ada-knowledge', 1, now(), now()),
                  ('{OUTSIDER}', 'Out Sider', 'out@example.com', 'out-knowledge', 1, now(), now());
           INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ('{PROJ}', 'Shop', 'shop-knowledge', 1, now(), now());
           INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{SERVICE}', 1, '{PROJ}', 'checkout', 'checkout-knowledge'),
                  ('{OTHER_SERVICE}', 1, '{PROJ}', 'billing', 'billing-knowledge');
           INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
           VALUES ('5e2a0000-0000-4000-8000-0000000000e1', 1, '{PROJ}', 'Operational', 'operational-knowledge', '#22c55e', 1);
           INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
           VALUES ('{MONITOR}', 1, '{PROJ}', 'Checkout API', 'checkout-api-knowledge', 'Manual', '5e2a0000-0000-4000-8000-0000000000e1');
           INSERT INTO "MonitorService" ("monitorId", "serviceId") VALUES ('{MONITOR}', '{SERVICE}');
           INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState")
           VALUES ('5e2a0000-0000-4000-8000-0000000000e2', 1, '{PROJ}', 'Created', 'created-knowledge', '#ef4444', 1, true, false),
                  ('5e2a0000-0000-4000-8000-0000000000e3', 1, '{PROJ}', 'Resolved', 'resolved-knowledge', '#22c55e', 3, false, true);
           INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ('5e2a0000-0000-4000-8000-0000000000e4', 1, '{PROJ}', 'Sev1', 'sev1-knowledge', '#ef4444', 1);
           INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isResolvedState")
           VALUES ('5e2a0000-0000-4000-8000-0000000000e5', 1, '{PROJ}', 'Created', '#ef4444', 1, true, false),
                  ('5e2a0000-0000-4000-8000-0000000000e6', 1, '{PROJ}', 'Resolved', '#22c55e', 2, false, true);
           INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ('5e2a0000-0000-4000-8000-0000000000e7', 1, '{PROJ}', 'High', 'high-knowledge', '#ef4444', 1);
           INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "rootCause", "postmortemNote", "isPrivate", "createdAt")
           VALUES ('{INC_A}', 1, '{PROJ}', 'Checkout is down', 'inc-a-knowledge', '5e2a0000-0000-4000-8000-0000000000e3', '5e2a0000-0000-4000-8000-0000000000e4', 11,
                   'Too many connections: the connection pool ran out after the deploy', NULL, false, now() - interval '1 day'),
                  ('{INC_B}', 1, '{PROJ}', 'Checkout is slow', 'inc-b-knowledge', '5e2a0000-0000-4000-8000-0000000000e3', '5e2a0000-0000-4000-8000-0000000000e4', 9,
                   NULL, E'## Root Cause\nThe connection pool was exhausted\n\n## Action Items\n- Alert on pool saturation\n', false, now() - interval '3 days'),
                  ('{INC_C}', 1, '{PROJ}', 'Orders fail to save', 'inc-c-knowledge', '5e2a0000-0000-4000-8000-0000000000e3', '5e2a0000-0000-4000-8000-0000000000e4', 5,
                   NULL, NULL, false, now() - interval '5 days'),
                  ('{INC_PRIVATE}', 1, '{PROJ}', 'Payroll leak', 'inc-private-knowledge', '5e2a0000-0000-4000-8000-0000000000e3', '5e2a0000-0000-4000-8000-0000000000e4', 4,
                   'A secret cause', NULL, true, now() - interval '2 hours'),
                  ('{INC_OPEN}', 1, '{PROJ}', 'Still open', 'inc-open-knowledge', '5e2a0000-0000-4000-8000-0000000000e2', '5e2a0000-0000-4000-8000-0000000000e4', 3,
                   'Not resolved yet', NULL, false, now() - interval '1 hour'),
                  ('{INC_OTHER}', 1, '{PROJ}', 'Invoices late', 'inc-other-knowledge', '5e2a0000-0000-4000-8000-0000000000e3', '5e2a0000-0000-4000-8000-0000000000e4', 2,
                   'Billing cron stalled', NULL, false, now() - interval '1 day'),
                  ('{INC_NOTHING}', 1, '{PROJ}', 'Blip', 'inc-nothing-knowledge', '5e2a0000-0000-4000-8000-0000000000e3', '5e2a0000-0000-4000-8000-0000000000e4', 1,
                   NULL, NULL, false, now() - interval '6 days');
           INSERT INTO "IncidentService" ("incidentId", "serviceId")
           VALUES ('{INC_A}', '{SERVICE}'), ('{INC_C}', '{SERVICE}'), ('{INC_PRIVATE}', '{SERVICE}'),
                  ('{INC_OPEN}', '{SERVICE}'), ('{INC_OTHER}', '{OTHER_SERVICE}'), ('{INC_NOTHING}', '{SERVICE}');
           INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ('{INC_B}', '{MONITOR}');
           INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "alertNumber", "rootCause", "monitorId", "createdAt")
           VALUES ('{ALERT_A}', 1, '{PROJ}', 'Checkout latency', '5e2a0000-0000-4000-8000-0000000000e6', '5e2a0000-0000-4000-8000-0000000000e7', 3,
                   'Connection pool ran out of connections', '{MONITOR}', now() - interval '2 days');
           INSERT INTO "AIRun" ("_id", "projectId", "runType", "status", "triggeredByIncidentId", "humanVerdict", "analysisTldr", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), '{PROJ}', 'Investigation', 'Completed', '{INC_C}', 'Confirmed',
                   'Disk full on db-1: no space left on device', now() - interval '5 days', now(), 1),
                  (gen_random_uuid(), '{PROJ}', 'Investigation', 'Completed', '{INC_NOTHING}', 'Rejected',
                   'A guess nobody confirmed', now() - interval '6 days', now(), 1);
           INSERT INTO "AutoRemediationSuggestion" ("version", "projectId", "incidentId", "status", "executionMode", "suggestionType", "runbookNameSnapshot", "verificationStatus")
           VALUES (1, '{PROJ}', '{INC_A}', 'AutoExecuted', 'FullAuto', 'Runbook', 'Recycle the pool', 'Verified');"#
    )))
    .execute(pool)
    .await?;
    Ok(())
}

async fn harness() -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    seed(&pool).await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let auth = Arc::new(InMemoryAuthResolver::new(SECRET));
    auth.add_project(ProjectAuthState {
        project_id: PROJ.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    for (user, permission) in [(OWNER, Some("ProjectOwner")), (OUTSIDER, None)] {
        auth.set_user_global_permissions(
            user,
            UserGlobalAccessPermission {
                project_ids: permission
                    .map(|_| vec![PROJ.to_string()])
                    .unwrap_or_default(),
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        if let Some(permission) = permission {
            auth.set_user_tenant_permissions(
                user,
                PROJ,
                UserTenantAccessPermission {
                    permissions: vec![UserPermission::allow(permission)],
                    is_sso_sign_in_awaited: false,
                },
                Vec::new(),
            );
        }
    }
    let token = |user: &str| {
        auth.sign_user_jwt(&UserSessionClaims {
            user_id: user.to_string(),
            session_id: None,
            is_master_admin: false,
            exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
        })
    };
    let (owner, outsider) = (token(OWNER)?, token(OUTSIDER)?);
    let state = ServiceKnowledgeState::new(auth.clone(), service, pool.clone());
    Ok(Some(Harness {
        _db: db,
        pool,
        app: build_service_knowledge_router(Arc::new(state)),
        owner,
        outsider,
    }))
}

impl Harness {
    async fn get(
        &self,
        service: &str,
        token: Option<&str>,
    ) -> Result<(StatusCode, Value, Option<String>), Box<dyn std::error::Error>> {
        let mut request = Request::builder()
            .method(Method::GET)
            .uri(format!("/service-knowledge/{service}"))
            .header(HEADER_PROJECT_ID, PROJ);
        if let Some(token) = token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        let response = self
            .app
            .clone()
            .oneshot(request.body(Body::empty())?)
            .await?;
        let status = response.status();
        let cache = response
            .headers()
            .get("cache-control")
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let bytes = response.into_body().collect().await?.to_bytes();
        let json = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, json, cache))
    }
}

#[tokio::test]
async fn the_services_recurring_failures_are_read_from_its_resolved_records() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let (status, body, cache) = h.get(SERVICE, Some(&h.owner)).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        cache.as_deref(),
        Some("no-store, no-cache, must-revalidate")
    );
    assert_eq!(body["serviceId"], json!(SERVICE));
    let failures = body["failures"].as_array().cloned().unwrap_or_default();
    assert_eq!(failures.len(), 2, "{body}");

    // The pool running out, three times: the incident linked to the service, the alert and the
    // incident its monitor raised. The cause recorded on the newest, the runbook that fixed it,
    // and what the postmortem said to do. Their causes read alike at Node's 0.3 similarity;
    // "Too many connections to the database after the deploy" alone reads 0.29 like the alert's,
    // and Node kept it a failure of its own.
    let pool = &failures[0];
    assert_eq!(pool["count"], json!(3));
    let records: Vec<(&str, &str, i64)> = pool["records"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|record| {
            (
                record["kind"].as_str().unwrap_or(""),
                record["id"].as_str().unwrap_or(""),
                record["number"].as_i64().unwrap_or(0),
            )
        })
        .collect();
    assert_eq!(
        records,
        vec![
            ("incident", INC_A, 11),
            ("alert", ALERT_A, 3),
            ("incident", INC_B, 9)
        ]
    );
    assert_eq!(pool["lastSeenAt"], pool["records"][0]["happenedAt"]);
    assert_eq!(
        pool["cause"],
        json!("Too many connections: the connection pool ran out after the deploy")
    );
    assert_eq!(pool["isConfirmedAnalysis"], json!(false));
    assert_eq!(
        pool["fix"],
        json!({ "runbookName": "Recycle the pool", "commands": [] })
    );
    assert_eq!(
        pool["preventionTakeaways"],
        json!(["Alert on pool saturation"])
    );
    assert!(pool.get("codeFixOutcomes").is_none());

    // A full disk, known from OneUptime AI's analysis that someone confirmed.
    let disk = &failures[1];
    assert_eq!(disk["count"], json!(1));
    assert_eq!(disk["records"][0]["id"], json!(INC_C));
    assert_eq!(
        disk["cause"],
        json!("Disk full on db-1: no space left on device")
    );
    assert_eq!(disk["isConfirmedAnalysis"], json!(true));
    assert_eq!(disk["fix"], Value::Null);

    // Never the private incident, the open one, another service's, or one nothing is known of.
    let text = body.to_string();
    for left_out in [INC_PRIVATE, INC_OPEN, INC_OTHER, INC_NOTHING] {
        assert!(!text.contains(left_out), "{left_out} is named: {body}");
    }

    // The other service knows its own.
    let (_, other, _) = h.get(OTHER_SERVICE, Some(&h.owner)).await?;
    assert_eq!(other["failures"][0]["cause"], json!("Billing cron stalled"));
    assert_eq!(other["failures"].as_array().map(Vec::len), Some(1));
    Ok(())
}

#[tokio::test]
async fn a_service_must_be_one_the_member_may_see() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let (status, body, _) = h.get("checkout", Some(&h.owner)).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], json!(SERVICE_ID_REFUSED_MESSAGE));

    let gone = uuid::Uuid::new_v4().to_string();
    let (status, body, _) = h.get(&gone, Some(&h.owner)).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], json!(SERVICE_NOT_FOUND_MESSAGE));

    // A deleted service is not found either.
    sqlx::query(r#"UPDATE "Service" SET "deletedAt" = now() WHERE "_id" = $1::uuid"#)
        .bind(OTHER_SERVICE)
        .execute(&h.pool)
        .await?;
    let (status, _, _) = h.get(OTHER_SERVICE, Some(&h.owner)).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, body, _) = h.get(SERVICE, Some(&h.outsider)).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (status, _, _) = h.get(SERVICE, None).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    Ok(())
}
