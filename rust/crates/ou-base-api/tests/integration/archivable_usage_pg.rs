//! Live PostgreSQL integration tests for `ou-base-api`'s real archivable value
//! usage endpoints (`GET|POST /api/<model>/:id/usage` and `POST /api/<model>/usage`,
//! migrated from the deleted duplicate `ou-domain-core/src/projects/archivable.rs`,
//! `#16178`).

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt as _;
use ou_base_api::router::{BaseApiConfig, BaseApiRouter};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::{
    PgServiceConfig, PlanType, SqlxPgExecutor, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::error::Error;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error>>;

const JWT_SECRET: &str = "archivable-usage-pg-jwt-secret";
const PROJECT_A: &str = "11111111-1111-4111-8111-111111111111";
const OWNER: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const NO_MANAGE_USER: &str = "99999999-9999-4999-8999-999999999999";

struct UsageHarness {
    app: Router,
    owner_jwt: String,
    no_manage_jwt: String,
}

async fn build_harness(pool: &PgPool) -> Result<UsageHarness, Box<dyn Error>> {
    let project_uuid = Uuid::parse_str(PROJECT_A)?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version")
           VALUES ($1, 'Alpha Project', 'alpha-archivable-usage', 1)"#,
    )
    .bind(project_uuid)
    .execute(pool)
    .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    resolver.add_project(ProjectAuthState {
        project_id: PROJECT_A.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });

    for (uid, perm) in [(OWNER, "ProjectOwner"), (NO_MANAGE_USER, "ReadIncident")] {
        resolver.set_user_global_permissions(
            uid,
            UserGlobalAccessPermission {
                project_ids: vec![PROJECT_A.to_string()],
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        resolver.set_user_tenant_permissions(
            uid,
            PROJECT_A,
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow(perm)],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
    }

    let exp = Some(chrono::Utc::now().timestamp() + 3600);
    let owner_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: OWNER.to_string(),
        is_master_admin: false,
        session_id: None,
        exp,
    })?;
    let no_manage_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: NO_MANAGE_USER.to_string(),
        is_master_admin: false,
        session_id: None,
        exp,
    })?;

    let app = BaseApiRouter::build(BaseApiConfig {
        executor: Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        auth_resolver: resolver,
        service_config: PgServiceConfig::default(),
        hooks: HashMap::new(),
        markdown_files_resolver: None,
        mount_prefix: "/api".to_string(),
    });

    Ok(UsageHarness {
        app,
        owner_jwt,
        no_manage_jwt,
    })
}

async fn send_json(
    app: &Router,
    method: Method,
    uri: &str,
    bearer: Option<&str>,
    project_id: Option<&str>,
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(tok) = bearer {
        builder = builder.header("authorization", format!("Bearer {tok}"));
    }
    if let Some(pid) = project_id {
        builder = builder.header(HEADER_PROJECT_ID, pid);
    }
    let req = if let Some(v) = body {
        builder = builder.header("content-type", "application/json");
        builder.body(Body::from(serde_json::to_vec(&v)?))?
    } else {
        builder.body(Body::empty())?
    };
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    Ok((status, val))
}

#[tokio::test]
async fn archivable_value_usage_routes_report_fk_m2m_jsonb_and_enforce_permissions() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool).await?;
    let project_id = Uuid::parse_str(PROJECT_A)?;

    let state_id = Uuid::new_v4();
    let sev_used_id = Uuid::new_v4();
    let sev_free_id = Uuid::new_v4();
    let label_id = Uuid::new_v4();
    let mon_status_id = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let mon_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "version")
           VALUES ($1, $2, 'Investigating', 'inv-usage', '#e74c3c', 1, 1)"#,
    )
    .bind(state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    for (sid, name, slug, ord) in [
        (sev_used_id, "SEV-1", "sev1-usage", 1_i32),
        (sev_free_id, "SEV-4", "sev4-usage", 2_i32),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version")
               VALUES ($1, $2, $3, $4, '#e74c3c', $5, 1)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .bind(ord)
        .execute(&pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version")
           VALUES ($1, $2, 'Tier-1', 'tier1-usage', '#3498db', 1)"#,
    )
    .bind(label_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug",
           "currentIncidentStateId", "incidentSeverityId", "version")
           VALUES ($1, $2, 'Outage', 'outage-usage', $3, $4, 1)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(state_id)
    .bind(sev_used_id)
    .execute(&pool)
    .await?;

    sqlx::query(r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ($1, $2)"#)
        .bind(inc_id)
        .bind(label_id)
        .execute(&pool)
        .await?;

    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "version")
           VALUES ($1, $2, 'Operational', 'op-usage', '#2ecc71', 1, 1)"#,
    )
    .bind(mon_status_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Include `sev_free_id` inside `Monitor.monitorSteps` JSONB so LeftDangling JSONB usage is exercised too.
    let monitor_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "data": {
                    "monitorCriteria": {
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "data": {
                                    "incidents": [{
                                        "incidentSeverityId": sev_free_id.to_string()
                                    }]
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType",
           "currentMonitorStatusId", "monitorSteps", "version")
           VALUES ($1, $2, 'API', 'api-usage', 'Manual', $3, $4, 1)"#,
    )
    .bind(mon_id)
    .bind(project_id)
    .bind(mon_status_id)
    .bind(monitor_steps)
    .execute(&pool)
    .await?;

    // 1. Permission refusal for a caller without Edit/Delete permission on IncidentSeverity.
    let (st, _) = send_json(
        &h.app,
        Method::GET,
        &format!("/api/incident-severity/{sev_used_id}/usage"),
        Some(&h.no_manage_jwt),
        Some(PROJECT_A),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // 2. GET /api/incident-severity/:id/usage returns the Incident Refused reference in `usage[]`.
    let (st, usage) = send_json(
        &h.app,
        Method::GET,
        &format!("/api/incident-severity/{sev_used_id}/usage"),
        Some(&h.owner_jwt),
        Some(PROJECT_A),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "GET usage failed: {usage}");
    let items = usage["usage"].as_array().ok_or("usage array")?;
    assert!(
        items
            .iter()
            .any(|p| p["tableName"] == "Incident" && p["count"] == 1 && p["effect"] == "Refused"),
        "expected Incident Refused reference in usage: {usage}"
    );

    // 3. POST /api/incident-severity/usage with purpose="Delete" flags sev_used_id in refusedValueIds
    //    while sev_free_id is deletable and surfaces its JSONB LeftDangling reference on Monitor.
    let (st, bulk_delete) = send_json(
        &h.app,
        Method::POST,
        "/api/incident-severity/usage",
        Some(&h.owner_jwt),
        Some(PROJECT_A),
        Some(json!({
            "purpose": "Delete",
            "ids": [sev_used_id.to_string(), sev_free_id.to_string()],
        })),
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::OK,
        "POST bulk delete usage failed: {bulk_delete}"
    );
    assert_eq!(
        bulk_delete["refusedValueIds"],
        json!([sev_used_id.to_string()])
    );
    assert!(
        bulk_delete["refusedUsage"].as_array().is_some_and(|arr| arr
            .iter()
            .any(|p| p["tableName"] == "Incident" && p["count"] == 1)),
        "expected refusedUsage Incident entry: {bulk_delete}"
    );
    assert!(
        bulk_delete["usage"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|p| {
                p["tableName"] == "Monitor" && p["count"] == 1 && p["effect"] == "LeftDangling"
            })),
        "expected LeftDangling Monitor JSONB reference for sev_free_id: {bulk_delete}"
    );

    // 4. POST /api/incident-severity/usage with purpose="Archive" aggregates all asked IDs with empty refusedValueIds.
    let (st, bulk_archive) = send_json(
        &h.app,
        Method::POST,
        "/api/incident-severity/usage",
        Some(&h.owner_jwt),
        Some(PROJECT_A),
        Some(json!({
            "purpose": "Archive",
            "ids": [sev_used_id.to_string(), sev_free_id.to_string()],
        })),
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::OK,
        "POST bulk archive usage failed: {bulk_archive}"
    );
    assert_eq!(bulk_archive["refusedValueIds"], json!([]));
    assert_eq!(bulk_archive["refusedUsage"], json!([]));
    assert!(
        bulk_archive["usage"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|p| p["tableName"] == "Incident")
                && arr.iter().any(|p| p["tableName"] == "Monitor")),
        "expected both Incident and Monitor entries in archive bulk usage: {bulk_archive}"
    );

    // 5. POST /api/label/:id/usage reports RemovedFromList on Incident.
    let (st, label_usage) = send_json(
        &h.app,
        Method::POST,
        &format!("/api/label/{label_id}/usage"),
        Some(&h.owner_jwt),
        Some(PROJECT_A),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "POST label usage failed: {label_usage}");
    let label_items = label_usage["usage"].as_array().ok_or("label usage array")?;
    assert!(
        label_items.iter().any(|p| {
            p["tableName"] == "Incident" && p["count"] == 1 && p["effect"] == "RemovedFromList"
        }),
        "expected Incident RemovedFromList in label usage: {label_usage}"
    );

    // 6. POST /api/monitor-status/:id/usage reports Monitor reference.
    let (st, ms_usage) = send_json(
        &h.app,
        Method::POST,
        &format!("/api/monitor-status/{mon_status_id}/usage"),
        Some(&h.owner_jwt),
        Some(PROJECT_A),
        Some(json!({})),
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::OK,
        "POST monitor-status usage failed: {ms_usage}"
    );
    assert!(
        ms_usage["usage"].as_array().is_some_and(|arr| arr
            .iter()
            .any(|p| p["tableName"] == "Monitor" && p["count"] == 1)),
        "expected Monitor reference in monitor-status usage: {ms_usage}"
    );

    // 7. Unknown ID returns 404 NotFound; empty ids returns 400 BadData.
    let missing_id = Uuid::new_v4();
    let (st, _) = send_json(
        &h.app,
        Method::GET,
        &format!("/api/incident-severity/{missing_id}/usage"),
        Some(&h.owner_jwt),
        Some(PROJECT_A),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, _) = send_json(
        &h.app,
        Method::POST,
        "/api/incident-severity/usage",
        Some(&h.owner_jwt),
        Some(PROJECT_A),
        Some(json!({ "ids": [] })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    Ok(())
}
