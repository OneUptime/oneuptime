//! Live-PostgreSQL integration tests for Wave 2 monitor/group/template parity
//! (`#14075`, `#13942`, `#13889`): `series-open-records` with Incident/Alert RBAC,
//! `list-telemetry` from `MonitorProbe.lastMonitoringLog`, `cloud-resource-suggestions`
//! with `dualstack.` matching and `MonitorCloudResource` exclusion, `deleteTemplateWhenDone`
//! blocking references, and `uptime-summary` owned-scope check.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::server_products::{
    product_off_message, OffProduct, ProductKey, ServerProductOffReason,
};
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn send_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    jwt: &str,
    project_id: Uuid,
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header("cookie", format!("user-token={jwt}"))
        .header(HEADER_PROJECT_ID, project_id.to_string());
    let body = if let Some(payload) = body {
        req = req.header("content-type", "application/json");
        Body::from(serde_json::to_vec(&payload)?)
    } else {
        Body::empty()
    };
    let response = app.clone().oneshot(req.body(body)?).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, json))
}

#[tokio::test]
async fn live_pg_monitor_parity_series_telemetry_cloud_suggestions_and_template_refs() -> TestResult
{
    let (_db, pool_owned) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool_owned;

    let project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let member_id = Uuid::new_v4();
    let status_up = Uuid::new_v4();
    let status_down = Uuid::new_v4();
    let mon_api = Uuid::new_v4();
    let mon_synth = Uuid::new_v4();
    let probe_id = Uuid::new_v4();
    let tpl_id = Uuid::new_v4();
    let inc_state_open = Uuid::new_v4();
    let inc_state_resolved = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let inc_open = Uuid::new_v4();
    let inc_private = Uuid::new_v4();
    let inc_resolved = Uuid::new_v4();
    let alert_state_open = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let alert_open = Uuid::new_v4();
    let cloud_match = Uuid::new_v4();
    let cloud_linked = Uuid::new_v4();
    let policy_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, 'Parity Proj', 'parity-proj', 1, now(), now())"#,
    )
    .bind(project_id)
    .execute(pool)
    .await?;

    for (uid, email, name) in [
        (owner_id, "owner@parity.test", "Owner"),
        (member_id, "member@parity.test", "Member"),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, 1, now(), now())"#,
        )
        .bind(uid)
        .bind(email)
        .bind(name)
        .bind(format!("user-{uid}"))
        .execute(pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color",
           "isOperationalState", "isOfflineState", "priority", "version", "createdAt", "updatedAt")
           VALUES
             ($1, $3, 'Operational', 'operational', '#2ecc71', true, false, 1, 1, now(), now()),
             ($2, $3, 'Offline', 'offline', '#e74c3c', false, true, 3, 1, now(), now())"#,
    )
    .bind(status_up)
    .bind(status_down)
    .bind(project_id)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "MonitorTemplate" ("_id", "projectId", "templateName", "slug",
           "monitorType", "monitoringInterval", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'HTTP Std', 'http-std', 'API', '*/5 * * * *', 1, now(), now())"#,
    )
    .bind(tpl_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    let api_steps = json!({
        "monitorStepsInstanceArray": [
            { "monitorDestination": { "_type": "URL", "value": "https://api-alb.us-east-1.elb.amazonaws.com/health" } }
        ]
    });
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType",
           "currentMonitorStatusId", "monitorSteps", "monitorTemplateId", "version",
           "createdAt", "updatedAt")
           VALUES
             ($1, $3, 'API Health', 'api-health', 'API', $4, $5, $6, 1, now(), now()),
             ($2, $3, 'Synth Flow', 'synth-flow', 'Synthetic Monitor', $4, '{}'::jsonb, NULL, 1, now(), now())"#,
    )
    .bind(mon_api)
    .bind(mon_synth)
    .bind(project_id)
    .bind(status_up)
    .bind(&api_steps)
    .bind(tpl_id)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "projectId", "key", "name", "slug", "probeVersion",
           "isGlobalProbe", "connectionStatus", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'pk-1', 'Probe 1', 'probe-1', '1.0.0', false, 'Connected', 1, now(), now())"#,
    )
    .bind(probe_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    let log_json = json!({
        "step-1": { "monitoredAt": "2026-04-01T10:00:00.000Z", "responseTimeInMs": 42.5 }
    });
    sqlx::query(
        r#"INSERT INTO "MonitorProbe" ("projectId", "probeId", "monitorId", "isEnabled",
           "lastPingAt", "lastCheckTimes", "lastMonitoringLog", "version", "createdAt", "updatedAt")
           VALUES
             ($1, $2, $3, true, '2026-04-01T10:00:00Z'::timestamptz, '{"s":"2026-04-01T10:00:00.000Z"}'::jsonb, $5, 1, now(), now()),
             ($1, $2, $4, true, '2026-04-01T10:01:00Z'::timestamptz, '{}'::jsonb, $5, 1, now(), now())"#,
    )
    .bind(project_id)
    .bind(probe_id)
    .bind(mon_api)
    .bind(mon_synth)
    .bind(&log_json)
    .execute(pool)
    .await?;

    // Incidents & Alerts for series-open-records.
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order",
           "isCreatedState", "isResolvedState", "version", "createdAt", "updatedAt")
           VALUES
             ($1, $3, 'Investigating', 'investigating', '#e74c3c', 1, true, false, 1, now(), now()),
             ($2, $3, 'Resolved', 'resolved', '#2ecc71', 2, false, true, 1, now(), now())"#,
    )
    .bind(inc_state_open)
    .bind(inc_state_resolved)
    .bind(project_id)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order",
           "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Critical', 'critical', '#e74c3c', 1, 1, now(), now())"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "incidentNumber",
           "currentIncidentStateId", "incidentSeverityId", "seriesFingerprint",
           "rolledUpSeriesFingerprints", "isPrivate", "version", "createdAt", "updatedAt")
           VALUES
             ($1, $4, 'Open public', 'open-pub', 101, $5, $7, 'fp-a', '["fp-b"]'::jsonb, false, 1, now(), now()),
             ($2, $4, 'Open private', 'open-priv', 102, $5, $7, 'fp-priv', NULL, true, 1, now(), now()),
             ($3, $4, 'Already resolved', 'resolved', 103, $6, $7, 'fp-a', NULL, false, 1, now(), now())"#,
    )
    .bind(inc_open)
    .bind(inc_private)
    .bind(inc_resolved)
    .bind(project_id)
    .bind(inc_state_open)
    .bind(inc_state_resolved)
    .bind(inc_sev)
    .execute(pool)
    .await?;

    for iid in [inc_open, inc_private, inc_resolved] {
        sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
            .bind(iid)
            .bind(mon_api)
            .execute(pool)
            .await?;
    }

    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "order",
           "isCreatedState", "isResolvedState", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Triggered', '#e74c3c', 1, true, false, 1, now(), now())"#,
    )
    .bind(alert_state_open)
    .bind(project_id)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order",
           "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'High', 'high', '#e67e22', 1, 1, now(), now())"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "projectId", "title", "alertNumber", "monitorId",
           "currentAlertStateId", "alertSeverityId", "seriesFingerprint", "version",
           "createdAt", "updatedAt")
           VALUES ($1, $2, 'CPU High', 77, $3, $4, $5, 'fp-alert', 1, now(), now())"#,
    )
    .bind(alert_open)
    .bind(project_id)
    .bind(mon_api)
    .bind(alert_state_open)
    .bind(alert_sev)
    .execute(pool)
    .await?;

    // CloudResource suggestions (dualstack. stripping + MonitorCloudResource exclusion).
    sqlx::query(
        r#"INSERT INTO "CloudResource" ("_id", "projectId", "name", "slug", "resourceIdentifier",
           "cloudProvider", "cloudResourceType", "cloudEndpoints", "isArchived", "version",
           "createdAt", "updatedAt")
           VALUES
             ($1, $3, 'API ALB', 'api-alb', 'aws:alb:api-alb', 'AWS', 'aws_alb', '["dualstack.api-alb.us-east-1.elb.amazonaws.com"]'::jsonb, false, 1, now(), now()),
             ($2, $3, 'Already Linked', 'linked', 'aws:alb:linked', 'AWS', 'aws_alb', '["api-alb.us-east-1.elb.amazonaws.com"]'::jsonb, false, 1, now(), now())"#,
    )
    .bind(cloud_match)
    .bind(cloud_linked)
    .bind(project_id)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "MonitorCloudResource" ("monitorId", "cloudResourceId") VALUES ($1, $2)"#,
    )
    .bind(mon_api)
    .bind(cloud_linked)
    .execute(pool)
    .await?;

    // NetworkAlertPolicy referencing tpl_id blocks deleteTemplateWhenDone.
    sqlx::query(
        r#"INSERT INTO "NetworkAlertPolicy" ("_id", "projectId", "name", "monitorTemplateId",
           "isEnabled", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Core Switches Policy', $3, true, 1, now(), now())"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .bind(tpl_id)
    .execute(pool)
    .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new("parity-pg-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    for (uid, perm) in [(owner_id, "ProjectOwner"), (member_id, "ProjectMember")] {
        resolver.set_user_global_permissions(
            uid.to_string(),
            UserGlobalAccessPermission {
                project_ids: vec![project_id.to_string()],
                global_permissions: vec!["User".to_string()],
            },
        );
        resolver.set_user_tenant_permissions(
            uid.to_string(),
            project_id.to_string(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions: vec![UserPermission::allow(perm)],
            },
            Vec::new(),
        );
    }
    let owner_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: owner_id.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;
    let member_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: member_id.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;

    let store = Arc::new(PgCoreStore::new(pool.clone()));
    let state = Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        resolver,
        store,
    ));
    let app = build_router(state);

    // 1. series-open-records: public open incident + rolledUp fp matched; resolved excluded; private hidden from non-owner member!
    let (st, body) = send_json(
        &app,
        Method::POST,
        "/api/monitor/series-open-records",
        &member_jwt,
        project_id,
        Some(json!({
            "monitorId": mon_api,
            "kind": "Incident",
            "fingerprints": ["fp-a", "fp-b", "fp-priv"],
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "body: {body}");
    let recs = body["records"].as_array().ok_or("no records")?;
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0]["_id"], inc_open.to_string());
    assert_eq!(recs[0]["number"], 101);
    assert_eq!(recs[0]["fingerprints"], json!(["fp-a", "fp-b"]));

    // Alert open series
    let (st, body) = send_json(
        &app,
        Method::POST,
        "/api/monitor/series-open-records",
        &owner_jwt,
        project_id,
        Some(json!({
            "monitorId": mon_api,
            "kind": "Alert",
            "fingerprints": ["fp-alert"],
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "body: {body}");
    assert_eq!(body["records"][0]["_id"], alert_open.to_string());
    assert_eq!(body["records"][0]["number"], 77);

    // 2. list-telemetry: API monitor returns 42.5ms, Synthetic Monitor returns null responseTimeInMs.
    let (st, body) = send_json(
        &app,
        Method::POST,
        "/api/monitor/list-telemetry",
        &owner_jwt,
        project_id,
        Some(json!({ "monitorIds": [mon_api, mon_synth] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "body: {body}");
    assert_eq!(body["monitors"][0]["responseTimeInMs"], json!(42.5));
    assert!(body["monitors"][0]["lastCheckedAt"].is_string());
    assert_eq!(body["monitors"][1]["responseTimeInMs"], Value::Null);
    assert!(body["monitors"][1]["lastCheckedAt"].is_string());

    // 3. cloud-resource-suggestions: matches dualstack ALB, excludes already-linked MonitorCloudResource.
    let (st, body) = send_json(
        &app,
        Method::GET,
        &format!("/api/monitor/cloud-resource-suggestions/{mon_api}"),
        &owner_jwt,
        project_id,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "body: {body}");
    let suggestions = body["suggestions"].as_array().ok_or("no suggestions")?;
    assert_eq!(suggestions.len(), 1);
    assert_eq!(suggestions[0]["cloudResourceId"], cloud_match.to_string());
    assert_eq!(suggestions[0]["name"], "API ALB");

    // 4. deleteTemplateWhenDone blocked by NetworkAlertPolicy referencing tpl_id.
    let (st, body) = send_json(
        &app,
        Method::POST,
        "/api/monitor-template-change/start",
        &owner_jwt,
        project_id,
        Some(json!({
            "monitorTemplateId": tpl_id,
            "settings": { "kind": "unlink", "deleteTemplateWhenDone": true },
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "body: {body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap_or_default()
            .contains("Core Switches Policy"),
        "expected policy name in refusal: {body}"
    );

    Ok(())
}

/// `POST /monitor/import/convert-query-with-ai` refuses while Monitors is
/// switched off on the server, as Node's `ServerProductRoutes.refuseWhileOff`
/// does, after the sign-in and before anything is converted; with Monitors
/// on, the alert rule's query is converted.
#[tokio::test]
async fn live_pg_monitor_query_conversion_waits_for_monitors_to_be_on() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let resolver = Arc::new(InMemoryAuthResolver::new("parity-pg-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        owner_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: vec!["User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        owner_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("ProjectOwner")],
        },
        Vec::new(),
    );
    let owner_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: owner_id.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;
    let app_with = |server_products: &str| {
        let mut state = CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            resolver.clone(),
            Arc::new(PgCoreStore::new(pool.clone())),
        );
        state.server_products_env = server_products.to_string();
        build_router(Arc::new(state))
    };
    let uri = "/api/monitor/import/convert-query-with-ai";
    let body = json!({ "language": "PromQL", "query": "up", "variableNames": ["job"] });

    let (status, refused) = send_json(
        &app_with("dashboards"),
        Method::POST,
        uri,
        &owner_jwt,
        project_id,
        Some(body.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(
        refused.get("message").or_else(|| refused.get("error")),
        Some(&json!(product_off_message(OffProduct {
            product: ProductKey::Monitors,
            reason: ServerProductOffReason::SwitchedOff,
        }))),
        "{refused}"
    );

    let (status, converted) = send_json(
        &app_with(""),
        Method::POST,
        uri,
        &owner_jwt,
        project_id,
        Some(body),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{converted}");
    assert_eq!(
        converted,
        json!({ "promQL": "up", "explanation": "The query as it was sent." })
    );
    Ok(())
}
