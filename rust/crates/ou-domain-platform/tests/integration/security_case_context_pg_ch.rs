//! Live PostgreSQL + ClickHouse integration tests for:
//! - `POST /api/security-case-context/matches`
//! - `POST /api/security-case-context/impact`
//! - `POST /api/security-case-context/story`

use crate::common;
use crate::common::{member_headers, send_json, HttpResponse, TestResult};
use axum::http::{Method, StatusCode};
use chrono::{Duration, Utc};
use ou_db_ch::rollup::key_for_host;
use ou_db_ch::testing::fresh_clickhouse_tables;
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
async fn security_case_context_matches_impact_and_story_work_end_to_end() -> TestResult {
    let Some((_pg_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch)) =
        fresh_clickhouse_tables(&["SecurityEventItemV1", "ChangeEventV1", "NetworkFlowV1"]).await?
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
           ) VALUES ($1, 'Context Test', $2, 1, 15, 'System', NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("ctx-test-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let host_id = Uuid::new_v4();
    let service_id = Uuid::new_v4();
    let inv_host_id = Uuid::new_v4();
    let inv_db_id = Uuid::new_v4();
    let monitor_status_id = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    let status_page_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let owner_user_id = Uuid::new_v4();
    let inc_state_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let declared_incident_id = Uuid::new_v4();
    let case_status_id = Uuid::new_v4();
    let case_priority_id = Uuid::new_v4();
    let case_id = Uuid::new_v4();
    let rule_kept_id = Uuid::new_v4();
    let rule_live_id = Uuid::new_v4();
    let det_kept_id = Uuid::new_v4();
    let det_live_id = Uuid::new_v4();
    let playbook_id = Uuid::new_v4();
    let playbook_run_id = Uuid::new_v4();
    let note_id = Uuid::new_v4();
    let exc_survivor_id = Uuid::new_v4();
    let exc_merged_id = Uuid::new_v4();
    let store_named_id = Uuid::new_v4();
    let store_reached_id = Uuid::new_v4();
    let identity_id = Uuid::new_v4();

    // Host, Service, Owners
    sqlx::query(
        r#"INSERT INTO "Host" (
               "_id", "projectId", "name", "slug", "hostIdentifier", "hostIpAddresses",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'App Host 1', $3, 'app-1.acme.internal', '203.0.113.50', 1, 'System', NOW(), NOW())"#,
    )
    .bind(host_id)
    .bind(project_id)
    .bind(format!("app-1-{}", host_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Service" (
               "_id", "projectId", "name", "slug", "telemetryServiceName",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'billing', $3, 'billing', 1, 'System', NOW(), NOW())"#,
    )
    .bind(service_id)
    .bind(project_id)
    .bind(format!("billing-{}", service_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'sre@acme.example', 'Pat SRE', $2, NOW(), NOW())"#,
    )
    .bind(owner_user_id)
    .bind(format!("pat-{}", owner_user_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" (
               "_id", "projectId", "name", "slug",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Platform Eng', $3, 1, 'System', NOW(), NOW())"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("plat-{}", team_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "HostOwnerTeam" ("_id", "projectId", "hostId", "teamId", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), $1, $2, $3, 1, 'System', NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(host_id)
    .bind(team_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "HostOwnerUser" ("_id", "projectId", "hostId", "userId", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), $1, $2, $3, 1, 'System', NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(host_id)
    .bind(owner_user_id)
    .execute(&pool)
    .await?;

    // InventoryItem + Relationship for topology dependencies (`calls`)
    let host_entity_key = key_for_host(&project_id.to_string(), "app-1.acme.internal");
    let db_entity_key = "db:orders-pg";
    sqlx::query(
        r#"INSERT INTO "InventoryItem" (
               "_id", "projectId", "entityType", "entityKey", "displayName",
               "source", "lastSeenAt", "identifyingAttributes",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES
           ($1, $3, 'host', $4, 'App Host 1', 'discovered', NOW(), $6, 1, 'System', NOW(), NOW()),
           ($2, $3, 'database', $5, 'Orders Postgres', 'discovered', NOW(), '{}'::jsonb, 1, 'System', NOW(), NOW())"#,
    )
    .bind(inv_host_id)
    .bind(inv_db_id)
    .bind(project_id)
    .bind(&host_entity_key)
    .bind(db_entity_key)
    .bind(json!({ "oneuptime.host.id": host_id.to_string(), "host.name": "app-1.acme.internal" }))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "InventoryItemRelationship" (
               "_id", "projectId", "fromEntityKey", "toEntityKey", "relationshipType",
               "callCount", "errorCount", "firstSeenAt", "lastSeenAt",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (gen_random_uuid(), $1, $2, $3, 'depends-on', 420, 3, NOW() - INTERVAL '1 hour', NOW(), 1, 'System', NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(&host_entity_key)
    .bind(db_entity_key)
    .execute(&pool)
    .await?;

    // Monitor + StatusPage + StatusPageResource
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
    sqlx::query(
        r#"INSERT INTO "Monitor" (
               "_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId",
               "monitorSteps", "isArchived",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'App Host Ping', $3, 'Ping', $4, $5, FALSE, 1, 'System', NOW(), NOW())"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(format!("mon-{}", monitor_id.simple()))
    .bind(monitor_status_id)
    .bind(json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": { "monitorDestination": { "_type": "Hostname", "value": "app-1.acme.internal" } }
            }]
        }
    }))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPage" (
               "_id", "projectId", "name", "slug",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Acme Status', $3, 1, 'System', NOW(), NOW())"#,
    )
    .bind(status_page_id)
    .bind(project_id)
    .bind(format!("acme-status-{}", status_page_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageResource" (
               "_id", "projectId", "statusPageId", "monitorId", "displayName", "order",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (gen_random_uuid(), $1, $2, $3, 'App Host', 1, 1, 'System', NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(status_page_id)
    .bind(monitor_id)
    .execute(&pool)
    .await?;

    // DataStore + DataSecurityIdentity + DataStoreAccess
    sqlx::query(
        r#"INSERT INTO "DataStore" (
               "_id", "projectId", "name", "storeKey", "kind", "sensitivity",
               "dataTypeIds", "estimatedRecords", "exposure", "isArchived",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES
           ($1, $3, 'Customer PII Bucket', 's3:customer-pii', 'S3 Bucket', 'Restricted', '["email","ssn"]'::jsonb, 150000, 'Private', FALSE, 1, 'System', NOW(), NOW()),
           ($2, $3, 'Audit Logs DB', 'rds:audit-logs', 'PostgreSQL', 'Internal', '["ip"]'::jsonb, 5000, 'Private', FALSE, 1, 'System', NOW(), NOW())"#,
    )
    .bind(store_named_id)
    .bind(store_reached_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataSecurityIdentity" (
               "_id", "projectId", "identityKey", "principal", "principalName", "principalType",
               "storeCount", "sensitiveStoreCount", "highestSensitivity", "riskScore",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'id-1', 'arn:aws:iam::123456789012:role/billing-app', 'billing-app', 'IAM Role', 2, 1, 'Restricted', 85, 1, 'System', NOW(), NOW())"#,
    )
    .bind(identity_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataStoreAccess" (
               "_id", "projectId", "dataStoreId", "accessKey", "principal", "isExternal",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES
           (gen_random_uuid(), $1, $2, 'acc-1', 'arn:aws:iam::123456789012:role/billing-app', FALSE, 1, 'System', NOW(), NOW()),
           (gen_random_uuid(), $1, $2, 'acc-2', 'arn:aws:iam::999999999999:root', TRUE, 1, 'System', NOW(), NOW()),
           (gen_random_uuid(), $1, $3, 'acc-3', 'arn:aws:iam::123456789012:role/billing-app', FALSE, 1, 'System', NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(store_named_id)
    .bind(store_reached_id)
    .execute(&pool)
    .await?;

    // Declared Incident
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
           ) VALUES ($1, $2, 'Billing breach declared', $3, 99, 'INC-99', $4, $5, 1, 'System', NOW(), NOW())"#,
    )
    .bind(declared_incident_id)
    .bind(project_id)
    .bind(format!("inc-99-{}", declared_incident_id.simple()))
    .bind(inc_state_id)
    .bind(inc_sev_id)
    .execute(&pool)
    .await?;

    // Merged TelemetryException (exc_merged -> exc_survivor)
    sqlx::query(
        r#"INSERT INTO "TelemetryException" (
               "_id", "projectId", "primaryEntityId", "fingerprint", "exceptionType", "message",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, 'fp-survivor', 'SqlSyntaxError', 'syntax error near UNION', 1, 'System', NOW(), NOW())"#,
    )
    .bind(exc_survivor_id)
    .bind(project_id)
    .bind(service_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TelemetryException" (
               "_id", "projectId", "primaryEntityId", "fingerprint", "exceptionType", "message",
               "mergedIntoTelemetryExceptionId",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, 'fp-merged-occ', 'SqlSyntaxError', 'merged dup', $4, 1, 'System', NOW(), NOW())"#,
    )
    .bind(exc_merged_id)
    .bind(project_id)
    .bind(service_id)
    .bind(exc_survivor_id)
    .execute(&pool)
    .await?;

    // Case Status, Priority, Case
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" (
               "_id", "projectId", "name", "slug", "color", "order", "isNewStatus",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Investigating', $3, '#f59e0b', 1, TRUE, 1, 'System', NOW(), NOW())"#,
    )
    .bind(case_status_id)
    .bind(project_id)
    .bind(format!("st-{}", case_status_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" (
               "_id", "projectId", "name", "slug", "color", "order", "isCriticalPriority",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Critical', $3, '#dc2626', 1, TRUE, 1, 'System', NOW(), NOW())"#,
    )
    .bind(case_priority_id)
    .bind(project_id)
    .bind(format!("pr-{}", case_priority_id.simple()))
    .execute(&pool)
    .await?;

    let first_detected_at = now - Duration::minutes(10);
    let last_detected_at = now - Duration::minutes(3);
    sqlx::query(
        r#"INSERT INTO "SecurityCase" (
               "_id", "projectId", "title", "source", "caseNumber", "caseNumberWithPrefix",
               "securityCaseStatusId", "securityCasePriorityId", "entities", "detectionCount",
               "firstDetectedAt", "lastDetectedAt", "acknowledgedAt", "incidentId",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'SQLi against billing', 'Detection Rule', 12, 'CASE-12',
                     $3, $4, $5, 2, $6, $7, $8, $9, 1, 'System', $6, NOW())"#,
    )
    .bind(case_id)
    .bind(project_id)
    .bind(case_status_id)
    .bind(case_priority_id)
    .bind(json!([
        { "type": "Host", "value": "app-1.acme.internal" },
        { "type": "IP Address", "value": "35.205.11.131" },
        { "type": "User", "value": "arn:aws:sts::123456789012:assumed-role/billing-app/sess-9" },
        { "type": "Data Store", "value": "data-store:s3:customer-pii" },
        { "type": "Data Store", "value": "売上データベース" }
    ]))
    .bind(first_detected_at)
    .bind(last_detected_at)
    .bind(now - Duration::minutes(2))
    .bind(declared_incident_id)
    .execute(&pool)
    .await?;

    // Detection rules (one with kept matchedEvents, one evaluated live against ClickHouse)
    let kept_yaml = r#"
title: SQL Injection Probe
status: stable
description: Detects SQLi keywords in web requests
references:
  - https://owasp.org/www-community/attacks/SQL_Injection
falsepositives:
  - Unknown
  - Security pen tests
logsource:
  category: webserver
detection:
  selection:
    targetResource|contains:
      - 'UNION SELECT'
  condition: selection
"#;
    let live_yaml = r#"
title: Path Traversal Attempt
status: stable
logsource:
  category: webserver
detection:
  selection:
    targetResource|contains:
      - '../etc/passwd'
  condition: selection
"#;
    sqlx::query(
        r#"INSERT INTO "DetectionRule" (
               "_id", "projectId", "name", "sigmaRuleYaml", "isEnabled", "isRealTime",
               "groupByField", "matchCountThreshold", "evaluationIntervalInMinutes", "responseSteps",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES
           ($1, $3, 'SQL Injection Probe', $4, TRUE, TRUE, 'principalIp', 1, 15, $6, 1, 'System', NOW(), NOW()),
           ($2, $3, 'Path Traversal Attempt', $5, TRUE, FALSE, 'principalIp', 1, 15, NULL, 1, 'System', NOW(), NOW())"#,
    )
    .bind(rule_kept_id)
    .bind(rule_live_id)
    .bind(project_id)
    .bind(kept_yaml)
    .bind(live_yaml)
    .bind(json!([{ "id": "block-src", "phase": "Contain", "text": "Block the client IP at the edge." }]))
    .execute(&pool)
    .await?;

    // Detections: opening (kept matchedEvents + unvouched proxy header + past retention) & second (ClickHouse fallback)
    let past_retention = (now - Duration::days(2)).to_rfc3339();
    let kept_payload = json!({
        "events": [{
            "time": first_detected_at.to_rfc3339(),
            "eventUid": "evt-kept-1",
            "sourceId": service_id.to_string(),
            "severityName": "High",
            "className": "HTTP Activity",
            "message": "GET /search?q=UNION%20SELECT",
            "principalIp": "35.205.11.131",
            "requestOutcome": "Reached Database",
            "retentionDate": past_retention,
            "attributes": {
                "oneuptime.request.client_address_trust": "trusted-proxy",
                "oneuptime.request.forwarded_by": "10.0.1.57"
            }
        }],
        "outcomes": { "Reached Database": 1 }
    });
    sqlx::query(
        r#"INSERT INTO "SecurityDetection" (
               "_id", "projectId", "securityCaseId", "title", "severity", "source",
               "ruleName", "groupValue", "fingerprint", "eventCount", "fireCount",
               "firstSeenAt", "lastSeenAt", "detectionRuleId", "matchedEvents",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES
           ($1, $3, $4, 'SQL Injection Probe', 'High', 'Detection Rule', 'SQL Injection Probe', '35.205.11.131', 'fp-1', 1, 2, $5, $6, $7, $9, 1, 'System', $5, NOW()),
           ($2, $3, $4, 'Path Traversal Attempt', 'Medium', 'Detection Rule', 'Path Traversal Attempt', '35.205.11.131', 'fp-2', 1, 1, $6, $6, $8, NULL, 1, 'System', $6, NOW())"#,
    )
    .bind(det_kept_id)
    .bind(det_live_id)
    .bind(project_id)
    .bind(case_id)
    .bind(first_detected_at)
    .bind(last_detected_at)
    .bind(rule_kept_id)
    .bind(rule_live_id)
    .bind(kept_payload)
    .execute(&pool)
    .await?;

    // Playbook run + Case note
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybook" ("_id", "projectId", "name", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Block attacker', 1, 'System', NOW(), NOW())"#,
    )
    .bind(playbook_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybookRun" (
               "_id", "projectId", "securityCaseId", "securityPlaybookId", "playbookName",
               "status", "triggeredByUserId",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, $4, 'Block attacker', 'Succeeded', $5, 1, 'System', $6, NOW())"#,
    )
    .bind(playbook_run_id)
    .bind(project_id)
    .bind(case_id)
    .bind(playbook_id)
    .bind(owner_user_id)
    .bind(now - Duration::minutes(1))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCaseNote" (
               "_id", "projectId", "securityCaseId", "note", "createdByUserId",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, E'Verified SQLi hit staging replica\nSecond line omitted from title', $4, 1, 'System', $5, NOW())"#,
    )
    .bind(note_id)
    .bind(project_id)
    .bind(case_id)
    .bind(owner_user_id)
    .bind(now - Duration::seconds(30))
    .execute(&pool)
    .await?;

    // ClickHouse rows:
    // 1. Live security events for rule_live + Story run + Exception + Edge activity + Reached App
    insert_ch_row(
        &ch,
        "SecurityEventItemV1",
        &json!({
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(now),
            "projectId": project_id.to_string(),
            "primaryEntityId": service_id.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": format_clickhouse_datetime64(last_detected_at - Duration::seconds(30)),
            "eventUid": "evt-live-1",
            "categoryUid": 4,
            "classUid": 4002,
            "className": "HTTP Activity",
            "severityId": 4,
            "severityName": "High",
            "message": "GET /files/../../etc/passwd",
            "vendorName": "App",
            "principalIp": "35.205.11.131",
            "targetResource": "/files/../etc/passwd",
            "requestOutcome": "Reached Database",
            "traceId": "trace-live-1",
            "spanId": "span-live-1",
            "observables": ["35.205.11.131", "app-1.acme.internal"],
            "attributes": {
                "web.attack.kind": "traversal",
                "oneuptime.exception.fingerprint": "fp-merged-occ",
                "oneuptime.exception.type": "SqlSyntaxError",
                "oneuptime.exception.message": "syntax error near UNION"
            },
            "attributeKeys": ["web.attack.kind", "oneuptime.exception.fingerprint"],
            "retentionDate": format_clickhouse_datetime(now + Duration::days(15))
        }),
    )
    .await?;
    insert_ch_row(
        &ch,
        "SecurityEventItemV1",
        &json!({
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(now),
            "projectId": project_id.to_string(),
            "primaryEntityId": service_id.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": format_clickhouse_datetime64(last_detected_at - Duration::seconds(10)),
            "eventUid": "evt-live-2",
            "categoryUid": 4,
            "classUid": 4002,
            "className": "HTTP Activity",
            "severityId": 3,
            "severityName": "Medium",
            "message": "GET /files/../../etc/hosts",
            "vendorName": "App",
            "principalIp": "35.205.11.131",
            "targetResource": "/files/../etc/hosts",
            "requestOutcome": "Rejected",
            "observables": ["35.205.11.131"],
            "attributes": { "web.attack.kind": "traversal" },
            "attributeKeys": ["web.attack.kind"],
            "retentionDate": format_clickhouse_datetime(now + Duration::days(15))
        }),
    )
    .await?;
    // Cloudflare edge event with sample_interval = 10
    insert_ch_row(
        &ch,
        "SecurityEventItemV1",
        &json!({
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(now),
            "projectId": project_id.to_string(),
            "primaryEntityId": service_id.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": format_clickhouse_datetime64(first_detected_at),
            "eventUid": "evt-edge-cf",
            "categoryUid": 4,
            "classUid": 4002,
            "className": "HTTP Activity",
            "severityId": 2,
            "severityName": "Low",
            "message": "Cloudflare challenged request",
            "vendorName": "Cloudflare",
            "principalIp": "35.205.11.131",
            "observables": ["35.205.11.131"],
            "attributes": {
                "oneuptime.edge.action": "challenged",
                "oneuptime.edge.sample_interval": "10"
            },
            "attributeKeys": ["oneuptime.edge.action", "oneuptime.edge.sample_interval"],
            "retentionDate": format_clickhouse_datetime(now + Duration::days(15))
        }),
    )
    .await?;

    // 2. ChangeEventV1 on host_id BEFORE firstDetectedAt (with service.version)
    insert_ch_row(
        &ch,
        "ChangeEventV1",
        &json!({
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(now),
            "projectId": project_id.to_string(),
            "primaryEntityId": host_id.to_string(),
            "primaryEntityType": "Host",
            "time": format_clickhouse_datetime64(first_detected_at - Duration::minutes(15)),
            "eventType": "deployment",
            "title": "Deploy billing v2.4.1",
            "attributes": { "service.version": "2.4.1" },
            "attributeKeys": ["service.version"],
            "retentionDate": format_clickhouse_datetime(now + Duration::days(15))
        }),
    )
    .await?;

    // 3. NetworkFlowV1 row for case IP 35.205.11.131 -> 198.51.100.77
    insert_ch_row(
        &ch,
        "NetworkFlowV1",
        &json!({
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(now),
            "projectId": project_id.to_string(),
            "networkDeviceId": "",
            "exporterIp": "10.0.0.1",
            "srcIp": "35.205.11.131",
            "dstIp": "198.51.100.77",
            "srcPort": 51234,
            "dstPort": 443,
            "protocol": 6,
            "inputInterfaceIndex": 1,
            "outputInterfaceIndex": 2,
            "octets": 8192,
            "packets": 16,
            "flowStartAt": format_clickhouse_datetime64(first_detected_at),
            "flowEndAt": format_clickhouse_datetime64(first_detected_at + Duration::seconds(5)),
            "ingestedAt": format_clickhouse_datetime64(now),
            "flowFormat": "netflow_v9",
            "samplingRate": 1,
            "flowCount": 1,
            "srcName": "",
            "dstName": ""
        }),
    )
    .await?;

    // === 1. POST /api/security-case-context/matches ===
    let matches_resp = post_as(
        &state,
        project_id,
        "ProjectOwner",
        "/api/security-case-context/matches",
        json!({ "caseId": case_id.to_string() }),
    )
    .await?;
    let matches_json = matches_resp.json()?;
    assert_eq!(matches_resp.status, StatusCode::OK, "body: {matches_json}");
    assert_eq!(matches_json["detectionCount"], json!(2));
    assert_eq!(matches_json["unreadableSources"], json!([]));
    assert_eq!(matches_json["failedSources"], json!([]));
    let dets = matches_json["detections"]
        .as_array()
        .ok_or("detections array")?;
    assert_eq!(dets.len(), 2);

    // Opening detection used kept matchedEvents, parsed lookFor, falsePositives, references, responseSteps
    assert_eq!(dets[0]["id"], json!(det_kept_id.to_string()));
    assert_eq!(dets[0]["isOpening"], json!(true));
    assert_eq!(dets[0]["isKept"], json!(true));
    assert_eq!(dets[0]["keptPastRetentionCount"], json!(1));
    assert_eq!(dets[0]["hiddenEventCount"], json!(0));
    assert_eq!(dets[0]["events"][0]["eventUid"], json!("evt-kept-1"));
    assert_eq!(
        dets[0]["rule"]["falsePositives"],
        json!(["Security pen tests"])
    );
    assert_eq!(
        dets[0]["rule"]["references"],
        json!(["https://owasp.org/www-community/attacks/SQL_Injection"])
    );
    assert_eq!(
        dets[0]["rule"]["lookFor"][0]["values"],
        json!(["UNION SELECT"])
    );
    assert_eq!(
        dets[0]["rule"]["responseSteps"][0]["id"],
        json!("block-src")
    );

    // Second detection fell back to ClickHouse via RuleCondition
    assert_eq!(dets[1]["id"], json!(det_live_id.to_string()));
    assert_eq!(dets[1]["isKept"], json!(false));
    assert_eq!(dets[1]["basis"], json!("RuleCondition"));
    assert_eq!(dets[1]["matchedEventCount"], json!(1));
    assert_eq!(dets[1]["events"][0]["eventUid"], json!("evt-live-1"));

    // Unvouched proxy forwarding detected on 35.205.11.131 through private unlisted 10.0.1.57
    assert_eq!(
        matches_json["unvouchedAddresses"],
        json!([{
            "address": "35.205.11.131",
            "proxy": "10.0.1.57",
            "reason": "private-unlisted"
        }])
    );

    // === 2. POST /api/security-case-context/impact ===
    let impact_resp = post_as(
        &state,
        project_id,
        "ProjectOwner",
        "/api/security-case-context/impact",
        json!({ "caseId": case_id.to_string() }),
    )
    .await?;
    let impact_json = impact_resp.json()?;
    assert_eq!(impact_resp.status, StatusCode::OK, "body: {impact_json}");
    assert_eq!(impact_json["unreadableSources"], json!([]));
    assert_eq!(impact_json["failedSources"], json!([]));

    let host_rec = impact_json["records"]
        .as_array()
        .ok_or("records array")?
        .iter()
        .find(|r| r["kind"] == "Host" && r["id"] == host_id.to_string())
        .ok_or_else(|| format!("missing Host in {impact_json}"))?;
    assert_eq!(
        host_rec["owners"]["teams"][0]["name"],
        json!("Platform Eng")
    );
    assert_eq!(host_rec["owners"]["users"][0]["name"], json!("Pat SRE"));
    assert_eq!(
        host_rec["lastChange"]["title"],
        json!("Deploy billing v2.4.1")
    );
    assert_eq!(host_rec["lastChange"]["version"], json!("2.4.1"));
    assert_eq!(
        host_rec["lastChange"]["isBeforeFirstDetection"],
        json!(true)
    );
    assert_eq!(host_rec["calls"][0]["name"], json!("Orders Postgres"));
    assert_eq!(host_rec["calls"][0]["callCount"], json!(420));

    assert_eq!(impact_json["statusPages"][0]["name"], json!("Acme Status"));
    assert_eq!(
        impact_json["flowPeers"][0]["peerAddress"],
        json!("198.51.100.77")
    );
    assert_eq!(impact_json["flowPeers"][0]["bytes"], json!(8192));
    assert_eq!(impact_json["internet"]["exposure"], json!("Yes"));
    assert_eq!(
        impact_json["internet"]["evidence"][0]["kind"],
        json!("PublicRequestReachedApp")
    );
    assert_eq!(
        impact_json["edge"]["addresses"][0]["edges"][0]["edge"],
        json!("Cloudflare")
    );
    assert_eq!(
        impact_json["edge"]["addresses"][0]["edges"][0]["challenged"],
        json!(10)
    );
    assert_eq!(
        impact_json["edge"]["addresses"][0]["edges"][0]["isEstimate"],
        json!(true)
    );
    assert_eq!(
        impact_json["edge"]["addresses"][0]["app"]["reachedDatabase"],
        json!(1)
    );

    // Data at risk: Restricted store first, with 2 distinct identities (1 external)
    let stores = impact_json["dataAtRisk"]["stores"]
        .as_array()
        .ok_or("stores array")?;
    assert_eq!(stores.len(), 2);
    assert_eq!(stores[0]["name"], json!("Customer PII Bucket"));
    assert_eq!(stores[0]["isNamedByCase"], json!(true));
    assert_eq!(stores[0]["identityCount"], json!(2));
    assert_eq!(stores[0]["externalIdentityCount"], json!(1));
    assert_eq!(stores[1]["name"], json!("Audit Logs DB"));
    assert_eq!(stores[1]["isNamedByCase"], json!(false));
    assert_eq!(
        impact_json["dataAtRisk"]["identities"][0]["name"],
        json!("billing-app")
    );

    // === 3. POST /api/security-case-context/story ===
    let story_resp = post_as(
        &state,
        project_id,
        "ProjectOwner",
        "/api/security-case-context/story",
        json!({ "caseId": case_id.to_string() }),
    )
    .await?;
    let story_json = story_resp.json()?;
    assert_eq!(story_resp.status, StatusCode::OK, "body: {story_json}");
    assert_eq!(story_json["unreadableSources"], json!([]));
    assert_eq!(story_json["failedSources"], json!([]));
    let items = story_json["items"].as_array().ok_or("story items")?;

    assert!(items.iter().any(|i| i["key"] == "case:opened"));
    assert!(items
        .iter()
        .any(|i| i["key"] == "case:acknowledged" && i["milestone"] == "Acknowledged"));
    assert!(items
        .iter()
        .any(|i| i["kind"] == "Detection" && i["links"]["detectionId"] == det_kept_id.to_string()));
    // Grouped event run of 2 traversal events headed by the Reached Database one
    let ev_run = items
        .iter()
        .find(|i| i["kind"] == "Events" && i["count"] == json!(2))
        .ok_or_else(|| format!("missing grouped event run in {story_json}"))?;
    assert_eq!(ev_run["requestOutcome"], json!("Reached Database"));
    assert_eq!(ev_run["links"]["eventUid"], json!("evt-live-1"));
    // Exception resolved through merged survivor TelemetryException!
    let exc_item = items
        .iter()
        .find(|i| i["kind"] == "Exception")
        .ok_or_else(|| format!("missing Exception item in {story_json}"))?;
    assert_eq!(
        exc_item["links"]["exceptionId"],
        json!(exc_survivor_id.to_string())
    );
    // Change, Declared Incident, PlaybookRun, Note
    assert!(items
        .iter()
        .any(|i| i["kind"] == "Change" && i["title"] == "Deploy billing v2.4.1"));
    assert!(items
        .iter()
        .any(|i| i["kind"] == "Incident" && i["number"] == "INC-99"));
    assert!(items.iter().any(|i| {
        i["kind"] == "PlaybookRun"
            && i["stateName"] == "Succeeded"
            && i["stateColor"] == "#2ab57d"
            && i["actorName"] == "Pat SRE"
    }));
    assert!(items.iter().any(|i| {
        i["kind"] == "Note"
            && i["title"] == "Verified SQLi hit staging replica"
            && i["actorName"] == "Pat SRE"
    }));

    // === 4. Validation & 404 ===
    let missing_resp = post_as(
        &state,
        project_id,
        "ProjectOwner",
        "/api/security-case-context/story",
        json!({ "caseId": Uuid::new_v4().to_string() }),
    )
    .await?;
    assert_eq!(missing_resp.status, StatusCode::NOT_FOUND);
    assert_eq!(
        missing_resp.json()?["error"],
        json!("This case could not be found.")
    );

    Ok(())
}
