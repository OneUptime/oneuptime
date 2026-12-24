//! Live PostgreSQL + ClickHouse integration tests for:
//! - `POST /api/security-case/connections`
//! - `POST /api/security-case/connections/telemetry`
//! - `POST /api/security-case/resource-security`
//! - `POST /api/security-case/resource-security-scope`

use crate::common;
use crate::common::{member_headers, send_json, HttpResponse, TestResult};
use axum::http::{Method, StatusCode};
use chrono::{Duration, Utc};
use ou_db_ch::testing::{fresh_clickhouse_tables, logged_queries};
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::state::*;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

fn build_state(
    pool: &PgPool,
    ch: Option<ClickHouseClient>,
) -> TestResult<Arc<PlatformDomainState>> {
    let config = PlatformConfig::default();
    let mut store = PgPlatformStore::new(pool.clone(), &config);
    if let Some(ch) = ch {
        store = store.with_clickhouse(ch);
    }
    let mut registry = PgHookRegistry::new();
    register_model_hooks(
        &mut registry,
        &SecurityDataHookDeps {
            postgres: Some(pool.clone()),
            ..SecurityDataHookDeps::default()
        },
    )?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: config.encryption_secret.clone(),
            hooks: registry,
            ..PgServiceConfig::default()
        },
    ));
    let mut state = PlatformDomainState::with_components(
        config,
        Arc::new(store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    );
    state.hooked_service = Some(service);
    Ok(Arc::new(state))
}

async fn post_as(
    state: &Arc<PlatformDomainState>,
    project_id: Uuid,
    permissions: &str,
    path: &str,
    body: Value,
) -> TestResult<HttpResponse> {
    let user_id = Uuid::new_v4().to_string();
    send_json(
        &common::router(Arc::clone(state)),
        Method::POST,
        path,
        &member_headers(&user_id, &project_id.to_string(), permissions),
        &body,
    )
    .await
}

async fn insert_ch_row(ch: &ClickHouseClient, table: &str, row: &Value) -> TestResult {
    let body = format!("{row}\n");
    let settings = ou_db_ch::ClickHouseInsertSettings::default().synchronous();
    ch.insert_json_each_row_bytes_with_settings(table, body.as_bytes(), &settings)
        .await?;
    Ok(())
}

#[tokio::test]
async fn connections_and_telemetry_mentions_resolve_records_facts_and_mentions_live() -> TestResult
{
    let Some((_pg_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch)) = fresh_clickhouse_tables(&[
        "SecurityEventItemV1",
        "LogItemV3",
        "SpanItemV3",
        "ChangeEventV1",
    ])
    .await?
    else {
        return Ok(());
    };
    let state = build_state(&pool, Some(ch.clone()))?;
    let project_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" (
               "_id", "name", "slug", "version", "defaultTelemetryRetentionInDays",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 'Connections Test', $2, 1, 15, 'System', NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("conn-test-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    // Seed Host (`web-1.acme.internal`, public IP `198.51.100.10`), Service (`checkout`),
    // CloudResource (Azure ID), Monitor checking `https://shop.acme.example/login`,
    // and two Users: one accepted member and one pending invitee whose account name must be withheld.
    let host_id = Uuid::new_v4();
    let service_id = Uuid::new_v4();
    let cloud_id = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    let monitor_status_id = Uuid::new_v4();
    let member_id = Uuid::new_v4();
    let pending_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let schedule_id = Uuid::new_v4();
    let inc_state_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    let case_status_id = Uuid::new_v4();
    let case_priority_id = Uuid::new_v4();
    let case_id = Uuid::new_v4();

    let azure_id =
        "/subscriptions/sub-1/resourceGroups/rg-prod/providers/Microsoft.Sql/servers/db1";

    sqlx::query(
        r#"INSERT INTO "Host" (
               "_id", "projectId", "name", "slug", "hostIdentifier", "hostIpAddresses",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Web 1', $3, 'web-1.acme.internal', '198.51.100.10, 10.0.0.5', 1, 'System', NOW(), NOW())"#,
    )
    .bind(host_id)
    .bind(project_id)
    .bind(format!("web-1-{}", host_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Service" (
               "_id", "projectId", "name", "slug", "telemetryServiceName",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'checkout', $3, 'checkout', 1, 'System', NOW(), NOW())"#,
    )
    .bind(service_id)
    .bind(project_id)
    .bind(format!("checkout-{}", service_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "CloudResource" (
               "_id", "projectId", "name", "slug", "resourceIdentifier", "cloudProvider", "cloudResourceType",
               "providerResourceId", "cloudEndpoints",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Prod SQL', $3, $3, 'azure', 'Microsoft.Sql/servers', $4, $5, 1, 'System', NOW(), NOW())"#,
    )
    .bind(cloud_id)
    .bind(project_id)
    .bind(format!("prod-sql-{}", cloud_id.simple()))
    .bind(azure_id)
    .bind(json!(["db1.database.windows.net"]))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "MonitorStatus" (
               "_id", "projectId", "name", "slug", "color", "isOperationalState", "priority",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Operational', $3, '#22c55e', TRUE, 1, 1, 'System', NOW(), NOW())"#,
    )
    .bind(monitor_status_id)
    .bind(project_id)
    .bind(format!("op-{}", monitor_status_id.simple()))
    .execute(&pool)
    .await?;

    let monitor_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "monitorDestination": { "_type": "URL", "value": "https://shop.acme.example/health" }
                }
            }]
        }
    });
    sqlx::query(
        r#"INSERT INTO "Monitor" (
               "_id", "projectId", "name", "slug", "monitorType", "monitorSteps",
               "currentMonitorStatusId", "isArchived",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Shop Health', $3, 'Website', $4, $5, FALSE, 1, 'System', NOW(), NOW())"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(format!("shop-{}", monitor_id.simple()))
    .bind(monitor_steps)
    .bind(monitor_status_id)
    .execute(&pool)
    .await?;

    // Active incident linked to host_id
    sqlx::query(
        r#"INSERT INTO "IncidentState" (
               "_id", "projectId", "name", "slug", "color", "order", "isCreatedState",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Investigating', $3, '#ef4444', 1, TRUE, 1, 'System', NOW(), NOW())"#,
    )
    .bind(inc_state_id)
    .bind(project_id)
    .bind(format!("inv-{}", inc_state_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" (
               "_id", "projectId", "name", "slug", "color", "order",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Critical', $3, '#dc2626', 1, 1, 'System', NOW(), NOW())"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .bind(format!("crit-{}", inc_sev_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "projectId", "title", "slug", "incidentNumber", "incidentNumberWithPrefix",
               "currentIncidentStateId", "incidentSeverityId",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Web 1 spike', $3, 42, 'INC-42', $4, $5, 1, 'System', NOW(), NOW())"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(format!("inc-42-{}", incident_id.simple()))
    .bind(inc_state_id)
    .bind(inc_sev_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentHost" ("incidentId", "hostId") VALUES ($1, $2)"#)
        .bind(incident_id)
        .bind(host_id)
        .execute(&pool)
        .await?;

    // Users + Team + Schedule
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "createdAt", "updatedAt")
           VALUES
           ($1, 1, 'alice@acme.example', 'Alice', $3, NOW(), NOW()),
           ($2, 1, 'pending@acme.example', 'Real Private Name', $4, NOW(), NOW())"#,
    )
    .bind(member_id)
    .bind(pending_id)
    .bind(format!("alice-{}", member_id.simple()))
    .bind(format!("pending-{}", pending_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" (
               "_id", "projectId", "name", "slug",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Security Ops', $3, 1, 'System', NOW(), NOW())"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("secops-{}", team_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" (
               "_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "inviteeName", "inviteeEmail",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES
           (gen_random_uuid(), $1, $2, $3, TRUE, NULL, NULL, 1, 'System', NOW(), NOW()),
           (gen_random_uuid(), $1, $2, $4, FALSE, 'Invited Bob', 'pending@acme.example', 1, 'System', NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(team_id)
    .bind(member_id)
    .bind(pending_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" (
               "_id", "projectId", "name", "slug", "currentUserIdOnRoster",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Primary SecOps', $3, $4, 1, 'System', NOW(), NOW())"#,
    )
    .bind(schedule_id)
    .bind(project_id)
    .bind(format!("primary-{}", schedule_id.simple()))
    .bind(member_id)
    .execute(&pool)
    .await?;

    // SecurityCase naming all of them
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" (
               "_id", "projectId", "name", "slug", "color", "order", "isNewStatus",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'New', $3, '#ef4444', 1, TRUE, 1, 'System', NOW(), NOW())"#,
    )
    .bind(case_status_id)
    .bind(project_id)
    .bind(format!("new-{}", case_status_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" (
               "_id", "projectId", "name", "slug", "color", "order", "isHighPriority",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'High', $3, '#ea580c', 2, TRUE, 1, 'System', NOW(), NOW())"#,
    )
    .bind(case_priority_id)
    .bind(project_id)
    .bind(format!("high-{}", case_priority_id.simple()))
    .execute(&pool)
    .await?;
    let case_entities = json!([
        { "type": "Host", "value": "web-1.acme.internal" },
        { "type": "IP Address", "value": "198.51.100.10" },
        { "type": "User", "value": "alice@acme.example" },
        { "type": "User", "value": "pending@acme.example" },
        { "type": "URL", "value": "https://shop.acme.example/admin" },
        { "type": "Other", "value": azure_id.to_uppercase() },
        { "type": "Host", "value": "unknown-box.acme.internal" }
    ]);
    sqlx::query(
        r#"INSERT INTO "SecurityCase" (
               "_id", "projectId", "title", "source", "caseNumber", "caseNumberWithPrefix",
               "securityCaseStatusId", "securityCasePriorityId", "entities",
               "firstDetectedAt", "lastDetectedAt",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Suspicious web activity', 'Detection Rule', 7, 'CASE-7', $3, $4, $5, $6, $6, 1, 'System', NOW(), NOW())"#,
    )
    .bind(case_id)
    .bind(project_id)
    .bind(case_status_id)
    .bind(case_priority_id)
    .bind(&case_entities)
    .bind(now - Duration::minutes(5))
    .execute(&pool)
    .await?;

    // ClickHouse rows:
    // 1. ChangeEventV1 on host_id during window
    insert_ch_row(
        &ch,
        "ChangeEventV1",
        &json!({
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(now),
            "projectId": project_id.to_string(),
            "primaryEntityId": host_id.to_string(),
            "primaryEntityType": "Host",
            "time": format_clickhouse_datetime64(now - Duration::minutes(10)),
            "eventType": "deployment",
            "title": "Deploy v2.4.1",
            "attributes": { "oneuptime.change.source": "api" },
            "attributeKeys": ["oneuptime.change.source"],
            "retentionDate": format_clickhouse_datetime(now + Duration::days(15))
        }),
    )
    .await?;

    // 2. SecurityEventItemV1 naming web-1.acme.internal and coming from checkout's logs
    insert_ch_row(
        &ch,
        "SecurityEventItemV1",
        &json!({
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(now),
            "projectId": project_id.to_string(),
            "primaryEntityId": service_id.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": format_clickhouse_datetime64(now - Duration::minutes(4)),
            "eventUid": "evt-conn-1",
            "categoryUid": 3,
            "classUid": 2004,
            "severityId": 4,
            "principalIp": "198.51.100.10",
            "targetHost": "web-1.acme.internal",
            "observables": ["web-1.acme.internal", "198.51.100.10", azure_id.to_lowercase()],
            "attributes": {
                "oneuptime.log.resource.id": service_id.to_string(),
                "oneuptime.log.resource.type": "OpenTelemetry"
            },
            "attributeKeys": ["oneuptime.log.resource.id", "oneuptime.log.resource.type"],
            "retentionDate": format_clickhouse_datetime(now + Duration::days(15))
        }),
    )
    .await?;

    // 3. LogItemV3 and SpanItemV3 mentioning `198.51.100.10` and `alice@acme.example`
    insert_ch_row(
        &ch,
        "LogItemV3",
        &json!({
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(now),
            "projectId": project_id.to_string(),
            "primaryEntityId": service_id.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": format_clickhouse_datetime64(now - Duration::minutes(3)),
            "timeUnixNano": (now - Duration::minutes(3)).timestamp_nanos_opt().unwrap_or(0),
            "body": "Denied request from 198.51.100.10:52144 for alice@acme.example",
            "attributes": {
                "client.address": "198.51.100.10",
                "resource.host.name": "web-1.acme.internal"
            },
            "attributeKeys": ["client.address", "resource.host.name"],
            "retentionDate": format_clickhouse_datetime(now + Duration::days(15))
        }),
    )
    .await?;
    // A line with 198.51.100.102 must NOT match 198.51.100.10!
    insert_ch_row(
        &ch,
        "LogItemV3",
        &json!({
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(now),
            "projectId": project_id.to_string(),
            "primaryEntityId": service_id.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": format_clickhouse_datetime64(now - Duration::minutes(2)),
            "timeUnixNano": (now - Duration::minutes(2)).timestamp_nanos_opt().unwrap_or(0),
            "body": "Allowed request from 198.51.100.102:443",
            "attributes": {},
            "attributeKeys": [],
            "retentionDate": format_clickhouse_datetime(now + Duration::days(15))
        }),
    )
    .await?;
    insert_ch_row(
        &ch,
        "SpanItemV3",
        &json!({
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(now),
            "projectId": project_id.to_string(),
            "primaryEntityId": service_id.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "startTime": format_clickhouse_datetime64(now - Duration::minutes(3)),
            "startTimeUnixNano": (now - Duration::minutes(3)).timestamp_nanos_opt().unwrap_or(0),
            "endTime": format_clickhouse_datetime64(now - Duration::minutes(3)),
            "endTimeUnixNano": (now - Duration::minutes(3)).timestamp_nanos_opt().unwrap_or(0),
            "traceId": "0123456789abcdef0123456789abcdef",
            "spanId": "0123456789abcdef",
            "name": "POST /login",
            "attributes": { "enduser.id": "alice@acme.example" },
            "attributeKeys": ["enduser.id"],
            "retentionDate": format_clickhouse_datetime(now + Duration::days(15))
        }),
    )
    .await?;

    // 1. Test POST /api/security-case/connections
    let conn_resp = post_as(
        &state,
        project_id,
        "ProjectOwner",
        "/api/security-case/connections",
        json!({ "caseId": case_id.to_string() }),
    )
    .await?;
    let conn_json = conn_resp.json()?;
    assert_eq!(conn_resp.status, StatusCode::OK, "body: {conn_json}");
    let resources = conn_json["resources"].as_array().ok_or("resources array")?;

    // Host found with Exact certainty, active incident INC-42, and recent change Deploy v2.4.1
    let host_res = resources
        .iter()
        .find(|r| r["kind"] == "Host" && r["id"] == host_id.to_string())
        .ok_or_else(|| format!("missing Host in {conn_json}"))?;
    assert_eq!(host_res["certainty"], json!("Exact"));
    assert_eq!(host_res["activeIncidents"]["count"], json!(1));
    assert_eq!(
        host_res["activeIncidents"]["items"][0]["number"],
        json!("INC-42")
    );
    assert_eq!(
        host_res["recentChanges"][0]["title"],
        json!("Deploy v2.4.1")
    );

    // CloudResource matched case-insensitively on Azure ID
    assert!(resources
        .iter()
        .any(|r| r["kind"] == "CloudResource" && r["id"] == cloud_id.to_string()));
    // Service matched via LogSource from SecurityEventItemV1
    assert!(resources
        .iter()
        .any(|r| r["kind"] == "Service" && r["id"] == service_id.to_string()));
    // Monitor matched via URL host `shop.acme.example`
    let mon_res = resources
        .iter()
        .find(|r| r["kind"] == "Monitor" && r["id"] == monitor_id.to_string())
        .ok_or_else(|| format!("missing Monitor in {conn_json}"))?;
    assert_eq!(mon_res["status"]["name"], json!("Operational"));

    // Accepted member shows teams + onCallSchedules (on call now)
    let alice_res = resources
        .iter()
        .find(|r| r["kind"] == "User" && r["id"] == member_id.to_string())
        .ok_or("missing Alice")?;
    assert_eq!(alice_res["name"], json!("Alice"));
    assert_eq!(alice_res["teams"]["count"], json!(1));
    assert_eq!(alice_res["onCallSchedules"]["count"], json!(1));
    assert_eq!(
        alice_res["onCallSchedules"]["items"][0]["isOnCallNow"],
        json!(true)
    );

    // Pending invitee's real account name is WITHHELD: shows inviteeName ("Invited Bob")!
    let bob_res = resources
        .iter()
        .find(|r| r["kind"] == "User" && r["id"] == pending_id.to_string())
        .ok_or("missing pending invitee")?;
    assert_eq!(bob_res["name"], json!("Invited Bob"));

    // Unknown host appears in unmatched
    assert!(conn_json["unmatched"]
        .as_array()
        .is_some_and(|u| u.iter().any(|e| e["value"] == "unknown-box.acme.internal")));

    // 2. Test POST /api/security-case/connections/telemetry
    let tel_resp = post_as(
        &state,
        project_id,
        "ProjectOwner",
        "/api/security-case/connections/telemetry",
        json!({ "caseId": case_id.to_string() }),
    )
    .await?;
    let tel_json = tel_resp.json()?;
    assert_eq!(tel_resp.status, StatusCode::OK, "body: {tel_json}");
    let values = tel_json["values"].as_array().ok_or("values array")?;
    let ip_val = values
        .iter()
        .find(|v| v["entityValue"] == "198.51.100.10")
        .ok_or_else(|| format!("missing IP telemetry hit in {tel_json}"))?;
    // Only the exact IP line matches (not 198.51.100.102!)
    assert_eq!(ip_val["logs"]["count"], json!(1));
    assert_eq!(ip_val["logs"]["sources"][0]["name"], json!("checkout"));
    let alice_val = values
        .iter()
        .find(|v| v["entityValue"] == "alice@acme.example")
        .ok_or("missing Alice telemetry hit")?;
    assert_eq!(alice_val["logs"]["count"], json!(1));
    assert_eq!(alice_val["traces"]["count"], json!(1));
    assert_eq!(alice_val["traces"]["places"][0]["key"], json!("enduser.id"));

    // 3. Test POST /api/security-case/resource-security (Host)
    let rs_resp = post_as(
        &state,
        project_id,
        "ProjectOwner",
        "/api/security-case/resource-security",
        json!({ "kind": "Host", "id": host_id.to_string() }),
    )
    .await?;
    let rs_json = rs_resp.json()?;
    assert_eq!(rs_resp.status, StatusCode::OK, "body: {rs_json}");
    assert_eq!(rs_json["isInUse"], json!(true));
    assert_eq!(rs_json["eventCount"], json!(1));
    assert_eq!(rs_json["findingCount"], json!(1));
    assert_eq!(rs_json["maxSeverityId"], json!(4));
    assert_eq!(rs_json["openCases"]["count"], json!(1));
    assert_eq!(rs_json["openCases"]["items"][0]["number"], json!("CASE-7"));

    // 4. Test POST /api/security-case/resource-security-scope (CloudResource & Service)
    let cloud_scope = post_as(
        &state,
        project_id,
        "ProjectOwner",
        "/api/security-case/resource-security-scope",
        json!({ "kind": "CloudResource", "id": cloud_id.to_string() }),
    )
    .await?;
    let cloud_scope_json = cloud_scope.json()?;
    assert_eq!(
        cloud_scope.status,
        StatusCode::OK,
        "body: {cloud_scope_json}"
    );
    assert_eq!(
        cloud_scope_json["scope"]["attributeKey"],
        json!("oneuptime.log.cloud.resource_id")
    );
    assert!(cloud_scope_json["scope"]["observables"]
        .as_array()
        .is_some_and(|arr| arr.iter().any(|v| v == &json!(azure_id.to_lowercase()))));

    let svc_scope = post_as(
        &state,
        project_id,
        "ProjectOwner",
        "/api/security-case/resource-security-scope",
        json!({ "kind": "Service", "id": service_id.to_string() }),
    )
    .await?;
    let svc_scope_json = svc_scope.json()?;
    assert_eq!(svc_scope.status, StatusCode::OK, "body: {svc_scope_json}");
    assert_eq!(svc_scope_json["isSearchedByLogs"], json!(true));
    assert_eq!(
        svc_scope_json["scope"]["attributeKey"],
        json!("oneuptime.log.resource.id")
    );
    assert_eq!(
        svc_scope_json["scope"]["attributeValues"],
        json!([service_id.to_string()])
    );

    // 5. ClickHouse's own log of these queries holds none of the values they looked for (#18724)
    let log = logged_queries(&ch).await?;
    let looked_for = |text: &str| {
        log.iter()
            .filter(|logged| logged.query.contains(text))
            .count()
    };
    // The resources and the owners the case's events lead to, and the events of the host.
    assert!(looked_for("hasAny(observables, ") >= 3, "{log:#?}");
    for value in ["web-1.acme.internal", "198.51.100.10", "alice@acme.example"] {
        let named: Vec<_> = (log.iter().filter(|logged| logged.query.contains(value))).collect();
        assert!(named.is_empty(), "{value} is in {named:#?}");
    }

    // 6. Validation errors match Node verbatim
    let bad_kind = post_as(
        &state,
        project_id,
        "ProjectOwner",
        "/api/security-case/resource-security",
        json!({ "kind": "NotAKind", "id": host_id.to_string() }),
    )
    .await?;
    assert_eq!(bad_kind.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        bad_kind.json()?["error"],
        json!("Name the kind of record to read.")
    );

    Ok(())
}
