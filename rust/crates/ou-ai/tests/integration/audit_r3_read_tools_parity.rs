//! Live PostgreSQL + ClickHouse regression tests for `#16581` (`R3-T5-05`):
//! Ask AI and investigation read tools at full Node/MCP parity across all 18 operational/security/
//! data-security PG tools, `query_slos`/`query_ai_insights`/`top_exceptions`/
//! `query_telemetry_resources`, and ClickHouse `search_logs`/`log_histogram`/`query_metrics`/
//! `query_traces`/`recent_changes`/`get_change_details` (including shipped commits via
//! `CodeHostCommits`).

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_ai::agentic::ObservabilityToolExecutor;
use ou_ai::code_fix::pull_request_opener::CodeHosts;
use ou_ai::code_host_commits::CodeHostCommits;
use ou_ai::toolbox::{
    HttpClickHouseQueryClient, PgClickHouseToolExecutor, ProjectScopedToolExecutor,
    ToolCallerContext,
};
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpRequest, CodeHostHttpResponse, CodeHostTransport,
};
use ou_db_pg::{
    find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const BASE_SHA: &str = "1111111111111111111111111111111111111111";
const HEAD_SHA: &str = "2222222222222222222222222222222222222222";
const ENCRYPTION_SECRET: &str = "r3-t5-05-change-commits-secret";

fn map_of(val: Value) -> Map<String, Value> {
    val.as_object().cloned().unwrap_or_default()
}

fn ch_time(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S%.6f").to_string()
}

fn nanos(at: DateTime<Utc>) -> i64 {
    at.timestamp_nanos_opt().unwrap_or(0)
}

fn ndjson(rows: &[Value]) -> String {
    rows.iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

fn ch_row(project: Uuid, entity: Uuid, fields: Value) -> Value {
    let mut row = json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": project.to_string(),
        "primaryEntityId": entity.to_string(),
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": Utc::now().format("%Y-%m-%d %H:%M:%S").to_string(),
    });
    if let (Value::Object(row), Value::Object(fields)) = (&mut row, fields) {
        row.extend(fields);
    }
    row
}

async fn call_json(
    exec: &dyn ObservabilityToolExecutor,
    project: Uuid,
    tool: &str,
    args: Value,
) -> Result<Value, Box<dyn std::error::Error>> {
    let outcome = exec
        .execute_observability_tool(&project.to_string(), tool, &map_of(args))
        .await
        .map_err(|e| format!("{tool} returned Err: {e}"))?;
    if !outcome.success {
        return Err(format!("{tool} failed: {:?}", outcome.error_message).into());
    }
    Ok(serde_json::from_str(&outcome.text)?)
}

fn owner_props(project: Uuid, user: Uuid) -> InteractionProps {
    InteractionProps {
        tenant_id: Some(project.to_string()),
        user_id: Some(user.to_string()),
        user_tenant_access_permission: HashMap::from([(
            project.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
        )]),
        ..InteractionProps::default()
    }
}

#[derive(Debug)]
struct MockGitLabChangeTransport;

#[async_trait]
impl CodeHostTransport for MockGitLabChangeTransport {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        if request.url.contains("/repository/compare") {
            return Ok(CodeHostHttpResponse::new(
                200,
                json!({
                    "commits": [
                        {
                            "id": HEAD_SHA,
                            "title": "Fix checkout timeout (!42)",
                            "message": "Fix checkout timeout (!42)\n\nIncrease pool size.",
                            "author_name": "Alice SRE",
                            "committed_date": "2026-12-20T12:00:00Z"
                        }
                    ],
                    "diffs": [
                        {
                            "new_path": "src/checkout/pool.rs",
                            "old_path": "src/checkout/pool.rs",
                            "new_file": false,
                            "renamed_file": false,
                            "deleted_file": false,
                            "diff": "@@ -10 +10 @@\n-max=5\n+max=25"
                        }
                    ]
                })
                .to_string(),
                BTreeMap::new(),
            ));
        }
        Ok(CodeHostHttpResponse::new(
            200,
            json!([]).to_string(),
            BTreeMap::new(),
        ))
    }
}

#[tokio::test]
async fn r3_t5_05_pg_read_tools_match_node_mcp_parity() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));

    let project_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'ParityProj', $1) RETURNING "_id""#,
    )
    .bind(format!("parity-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;

    let alice_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "User" (version, name, email, slug) VALUES (1, 'Alice OnCall', $1, $2) RETURNING "_id""#,
    )
    .bind(format!("alice-{}@example.com", Uuid::new_v4().simple()))
    .bind(format!("alice-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    // Bob has not accepted his invitation yet, so Alice is shown his address, not his name.
    let bob_address = format!("bob-{}@example.com", Uuid::new_v4().simple());
    let bob_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "User" (version, name, email, slug) VALUES (1, 'Bob Backup', $1, $2) RETURNING "_id""#,
    )
    .bind(&bob_address)
    .bind(format!("bob-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let carol_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "User" (version, name, email, slug) VALUES (1, 'Carol Layer', $1, $2) RETURNING "_id""#,
    )
    .bind(format!("carol-{}@example.com", Uuid::new_v4().simple()))
    .bind(format!("carol-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;

    // 1. Teams + accepted vs unaccepted members
    let team_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Team" (version, "projectId", name, slug, description)
           VALUES (1, $1, 'Core SRE', 'core-sre', 'Handles production incidents') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" (version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES (1, $1, $2, $3, TRUE), (1, $1, $2, $4, FALSE)"#,
    )
    .bind(project_id)
    .bind(team_id)
    .bind(alice_id)
    .bind(bob_id)
    .execute(&pool)
    .await?;

    // 2. On-call schedules (one with roster, one relying on layer fallback) + policy + escalation rules
    let sched_active_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OnCallDutyPolicySchedule"
               (version, "projectId", name, slug, "currentUserIdOnRoster", "nextUserIdOnRoster",
                "rosterStartAt", "rosterHandoffAt")
           VALUES (1, $1, 'Primary Weekly', 'primary-weekly', $2, $3, NOW() - INTERVAL '1 day', NOW() + INTERVAL '6 days')
           RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(alice_id)
    .bind(bob_id)
    .fetch_one(&pool)
    .await?;

    let sched_layer_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OnCallDutyPolicySchedule" (version, "projectId", name, slug)
           VALUES (1, $1, 'Fallback Layer Schedule', 'fallback-layer') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let layer_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayer"
               (version, "projectId", "onCallDutyPolicyScheduleId", name, "order", "startsAt", "handOffTime")
           VALUES (1, $1, $2, 'Layer 1', 1, NOW() - INTERVAL '2 days', NOW()) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(sched_layer_id)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayerUser"
               (version, "projectId", "onCallDutyPolicyScheduleId", "onCallDutyPolicyScheduleLayerId",
                "userId", "order")
           VALUES (1, $1, $2, $3, $4, 1)"#,
    )
    .bind(project_id)
    .bind(sched_layer_id)
    .bind(layer_id)
    .bind(carol_id)
    .execute(&pool)
    .await?;

    let policy_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OnCallDutyPolicy" (version, "projectId", name, slug, description)
           VALUES (1, $1, 'Tier 1 Pager', 'tier-1-pager', 'Primary escalation') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let rule_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule"
               (version, "projectId", "onCallDutyPolicyId", name, "order", "escalateAfterInMinutes")
           VALUES (1, $1, $2, 'Level 1', 1, 15) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(policy_id)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleSchedule"
               (version, "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                "onCallDutyPolicyScheduleId")
           VALUES (1, $1, $2, $3, $4)"#,
    )
    .bind(project_id)
    .bind(policy_id)
    .bind(rule_id)
    .bind(sched_active_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleUser"
               (version, "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "userId")
           VALUES (1, $1, $2, $3, $4)"#,
    )
    .bind(project_id)
    .bind(policy_id)
    .bind(rule_id)
    .bind(bob_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleTeam"
               (version, "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "teamId")
           VALUES (1, $1, $2, $3, $4)"#,
    )
    .bind(project_id)
    .bind(policy_id)
    .bind(rule_id)
    .bind(team_id)
    .execute(&pool)
    .await?;

    // 3. Incidents (public + private) & On-Call Pages (real page + private page + Test Page)
    let inc_state_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Investigating', 'investigating', '#ff0000', 1) RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let inc_sev_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Critical', 'critical', '#ff0000', 1) RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let inc_pub_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Incident" (version, "projectId", title, slug, "currentIncidentStateId",
               "incidentSeverityId", "isPrivate")
           VALUES (1, $1, 'Public API Outage', 'pub-api-outage', $2, $3, FALSE) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(inc_state_id)
    .bind(inc_sev_id)
    .fetch_one(&pool)
    .await?;
    let inc_priv_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Incident" (version, "projectId", title, slug, "currentIncidentStateId",
               "incidentSeverityId", "isPrivate")
           VALUES (1, $1, 'Confidential Breach', 'conf-breach', $2, $3, TRUE) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(inc_state_id)
    .bind(inc_sev_id)
    .fetch_one(&pool)
    .await?;

    let pub_log_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
               (version, "projectId", "onCallDutyPolicyId", "triggeredByIncidentId", status,
                "statusMessage", "userNotificationEventType")
           VALUES (1, $1, $2, $3, 'Executed', 'Paged primary', 'Incident Created') RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(policy_id)
    .bind(inc_pub_id)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
               (version, "projectId", "onCallDutyPolicyId", "triggeredByIncidentId", status,
                "statusMessage", "userNotificationEventType")
           VALUES
               (1, $1, $2, $3, 'Executed', 'Paged private', 'Incident Created'),
               (1, $1, $2, NULL, 'Executed', 'Synthetic test page', 'Test Page')"#,
    )
    .bind(project_id)
    .bind(policy_id)
    .bind(inc_priv_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline"
               (version, "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId",
                "alertSentToUserId", status, "statusMessage", "userNotificationEventType",
                "isAcknowledged", "acknowledgedAt")
           VALUES (1, $1, $2, $3, $4, 'NotificationSent', 'SMS sent', 'Incident Created', TRUE, NOW())"#,
    )
    .bind(project_id)
    .bind(policy_id)
    .bind(pub_log_id)
    .bind(alice_id)
    .execute(&pool)
    .await?;

    // 3b. Alert (private) + alert-triggered and manual on-call execution logs
    let alert_state_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AlertState" (version, "projectId", name, color, "order")
           VALUES (1, $1, 'Triggered', '#ef4444', 1) RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let alert_sev_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AlertSeverity" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'High', 'high', '#f97316', 1) RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let alert_priv_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Alert" (version, "projectId", title, "currentAlertStateId",
               "alertSeverityId", "isPrivate")
           VALUES (1, $1, 'Private Security Alert', $2, $3, TRUE) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(alert_state_id)
    .bind(alert_sev_id)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
               (version, "projectId", "onCallDutyPolicyId", "triggeredByAlertId",
                "triggeredByUserId", status, "statusMessage", "userNotificationEventType")
           VALUES
               (1, $1, $2, $3, NULL, 'Executed', 'Paged private alert', 'Alert Created'),
               (1, $1, $2, NULL, $4, 'Executed', 'Manual page', 'Manual')"#,
    )
    .bind(project_id)
    .bind(policy_id)
    .bind(alert_priv_id)
    .bind(alice_id)
    .execute(&pool)
    .await?;

    // 4. CloudAccount + CloudResource (with tags, metadata, relationships, endpoints, readings)
    let cloud_acct_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CloudAccount" (version, "projectId", name, provider, "accountId", environment)
           VALUES
               (1, $1, 'AWS Prod Account', 'aws', '111122223333', 'Production'),
               (1, $1, 'GCP Staging', 'gcp', 'gcp-staging-1', 'Staging')
           RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let cloud_res_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CloudResource"
               (version, "projectId", name, slug, "resourceIdentifier", "cloudResourceKind",
                "cloudResourceType", "cloudProvider", "cloudRegion", "providerResourceId",
                "healthSeverity", "cloudTags", "cloudProperties", "cloudRelationships",
                "cloudEndpoints", "cloudReadings")
           VALUES (1, $1, 'checkout-rds', 'checkout-rds', 'arn:aws:rds:us-east-1:111:db:checkout',
                   'RdsInstance', 'aws.rds.instance', 'aws', 'us-east-1', 'db-checkout-1',
                   'Warning',
                   '{"env":"prod","team":"payments"}'::jsonb,
                   '{"engine":"postgres","multiAz":true}'::jsonb,
                   '[{"relation":"attachedTo","target":"vpc-123"}]'::jsonb,
                   '[{"host":"checkout.rds.internal","port":5432}]'::jsonb,
                   '{"cpuPercent":84.5}'::jsonb)
           RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;

    // 5. StatusPage + Resource + Subscriber + Announcement + ScheduledMaintenance
    let sp_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "StatusPage" (version, "projectId", name, slug, "pageTitle", "isPublicStatusPage")
           VALUES (1, $1, 'Acme Public Status', $2, 'Acme Health', TRUE) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(format!("acme-sp-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPage" (version, "projectId", name, slug, "pageTitle", "isPublicStatusPage")
           VALUES (1, $1, 'Internal Status', $2, 'Internal Health', FALSE)"#,
    )
    .bind(project_id)
    .bind(format!("int-sp-{}", Uuid::new_v4().simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageResource" (version, "projectId", "statusPageId", "displayName", "order")
           VALUES (1, $1, $2, 'Checkout API', 1)"#,
    )
    .bind(project_id)
    .bind(sp_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageSubscriber" (version, "projectId", "statusPageId", "subscriberEmail")
           VALUES (1, $1, $2, 'ops@customer.example')"#,
    )
    .bind(project_id)
    .bind(sp_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageAnnouncement" (version, "projectId", title, description, "showAnnouncementAt")
           VALUES (1, $1, 'Scheduled DB Migration', 'Brief read-only mode', NOW())"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    let maint_state_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ScheduledMaintenanceState" (version, "projectId", name, slug, color, "order", "isScheduledState")
           VALUES (1, $1, 'Scheduled', 'scheduled', '#3b82f6', 1, TRUE) RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let maint_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ScheduledMaintenance"
               (version, "projectId", title, slug, description, "currentScheduledMaintenanceStateId",
                "startsAt", "endsAt")
           VALUES (1, $1, 'Postgres 17 Upgrade', 'pg17-upgrade', 'Minor patch window', $2,
                   NOW() + INTERVAL '2 hours', NOW() + INTERVAL '4 hours')
           RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(maint_state_id)
    .fetch_one(&pool)
    .await?;

    // 6. Runbook + RunbookExecution & Workflow + WorkflowLog
    let runbook_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Runbook" (version, "projectId", name, slug, description, "isEnabled", steps)
           VALUES (1, $1, 'Drain Traffic', 'drain-traffic', 'Drains unhealthy pods', TRUE,
                   '[{"id":"s1","name":"Cordon node","stepType":"Manual"}]'::jsonb)
           RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "RunbookExecution"
               (version, "projectId", "runbookId", "runbookNameSnapshot", status, "startedAt")
           VALUES (1, $1, $2, 'Drain Traffic', 'Completed', NOW())"#,
    )
    .bind(project_id)
    .bind(runbook_id)
    .execute(&pool)
    .await?;

    let workflow_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Workflow" (version, "projectId", name, slug, description, "isEnabled", graph)
           VALUES (1, $1, 'Escalate P1', 'escalate-p1', 'Posts to Slack', TRUE,
                   '{"nodes":[{"id":"n1","data":{"title":"Webhook Trigger","metadataId":"webhook"}}]}'::jsonb)
           RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkflowLog" (version, "projectId", "workflowId", "workflowStatus", logs, "startedAt")
           VALUES (1, $1, $2, 'Success', 'Triggered webhook', NOW())"#,
    )
    .bind(project_id)
    .bind(workflow_id)
    .execute(&pool)
    .await?;

    // 7. SecurityCase + SecurityPlaybook
    let sc_status_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "SecurityCaseStatus" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Open', 'open', '#ef4444', 1) RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let sc_prio_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "SecurityCasePriority" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'High', 'high', '#f97316', 1) RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCase"
               (version, "projectId", title, "securityCaseStatusId", "securityCasePriorityId",
                entities, "detectionCount")
           VALUES (1, $1, 'Suspicious IAM Key', $2, $3, '["198.51.100.7","root-user"]'::jsonb, 4)"#,
    )
    .bind(project_id)
    .bind(sc_status_id)
    .bind(sc_prio_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybook" (version, "projectId", name, trigger, "isEnabled", "runCount", steps)
           VALUES (1, $1, 'Revoke IAM Key', 'Manual', TRUE, 2,
                   '[{"name":"Disable key","type":"Action"}]'::jsonb)"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    // 8. DataStore + DataStoreFinding + DataSecurityIssue + DataStoreAccess + DataSecurityAiProposal
    let ds_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DataStore"
               (version, "projectId", name, "storeKey", kind, provider, sensitivity, exposure)
           VALUES (1, $1, 'Customers S3', 's3://customers-pii', 'AWS S3 Bucket', 'AWS', 'High', 'Public')
           RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataStoreFinding"
               (version, "projectId", "dataStoreId", "findingKey", "dataTypeId", "dataTypeName",
                "dataCategory", location)
           VALUES (1, $1, $2, 'col:ssn', 'us-ssn', 'US Social Security Number', 'PII', 'users.ssn')"#,
    )
    .bind(project_id)
    .bind(ds_id)
    .execute(&pool)
    .await?;
    let dsi_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DataSecurityIssue"
               (version, "projectId", "dataStoreId", "issueKey", "checkId", title, status, severity, "riskScore")
           VALUES (1, $1, $2, 'issue-public-s3', 's3-public-read', 'Public PII Bucket', 'Open', 'Critical', 95)
           RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(ds_id)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataStoreAccess"
               (version, "projectId", "dataStoreId", "accessKey", principal, "principalType",
                "accessLevel", "isExternal")
           VALUES
               (1, $1, $2, 'ext-1', 'arn:aws:iam::999999999999:root', 'CrossAccount', 'Admin', TRUE),
               (1, $1, $2, 'int-1', 'internal-reader', 'IAMRole', 'Read', FALSE)"#,
    )
    .bind(project_id)
    .bind(ds_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataSecurityAiProposal"
               (version, "projectId", "dataSecurityIssueId", "dataStoreId", title, status, kind,
                work, safety, autonomy, "planKey", "planFingerprint", "riskScore")
           VALUES
               (1, $1, $2, $3, 'Block S3 Public Access', 'Proposed', 'CloudFix',
                'block_public_access', 'Reversible', 'Ask', 'plan-1', 'fp-1', 80),
               (1, $1, $2, $3, 'Old Applied Fix', 'Applied', 'CloudFix',
                'block_public_access', 'Reversible', 'Ask', 'plan-2', 'fp-2', 50)"#,
    )
    .bind(project_id)
    .bind(dsi_id)
    .bind(ds_id)
    .execute(&pool)
    .await?;

    // 9. RumApplication + CodeRepository + Service + SLO + AIInsight + TelemetryException + Host
    let rum_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "RumApplication" (version, "projectId", name, slug, description, "appIdentifier")
           VALUES (1, $1, 'Checkout Web', 'checkout-web', 'Storefront SPA', 'rum-checkout-web') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let service_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Service" (version, "projectId", name, slug)
           VALUES (1, $1, 'checkout-api', 'checkout-api') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository"
               (version, "projectId", name, slug, "repositoryHostedAt", "organizationName",
                "repositoryName", "mainBranchName")
           VALUES (1, $1, 'Checkout Repo', 'checkout-repo', 'GitHub', 'acme', 'checkout', 'main')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let slo_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ServiceLevelObjective"
               (version, "projectId", name, slug, "sliType", "targetPercentage",
                "windowDays", "sloStatus", "isArchived", "currentSliPercentage")
           VALUES
               (1, $1, 'Checkout Availability', 'checkout-avail', 'Monitor Uptime', 99.9, 30, 'Breached', FALSE, 98.5),
               (1, $1, 'Archived SLO', 'archived-slo', 'Monitor Uptime', 99.0, 30, 'Healthy', TRUE, 99.9)
           RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIInsight"
               (version, "projectId", "insightType", severity, status, fingerprint, title,
                "detailMarkdown", "firstSeenAt", "lastSeenAt", "telemetryServiceId", "serviceName",
                "occurrenceCount")
           VALUES
               (1, $1, 'LatencyRegression', 'High', 'Open', 'fp-ins-1', 'Slow checkout SQL',
                'Latency increased after deploy', NOW(), NOW(), $2, 'checkout-api', 12),
               (1, $1, 'ErrorSpike', 'Low', 'Dismissed', 'fp-ins-2', 'Old dismissed insight',
                'Dismissed item', NOW(), NOW(), NULL, 'other-svc', 1)"#,
    )
    .bind(project_id)
    .bind(service_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TelemetryException"
               (version, "projectId", "primaryEntityId", "exceptionType", message, fingerprint,
                "occuranceCount", "isResolved", "firstSeenAt", "lastSeenAt")
           VALUES
               (1, $1, $2, 'TimeoutError', 'DB pool exhausted', 'fp-recent', 77, FALSE, NOW() - INTERVAL '1 hour', NOW()),
               (1, $1, $2, 'LegacyError', 'Stale exception', 'fp-old', 999, FALSE, NOW() - INTERVAL '10 days', NOW() - INTERVAL '10 days')"#,
    )
    .bind(project_id)
    .bind(service_id)
    .execute(&pool)
    .await?;
    let host_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Host" (version, "projectId", name, slug, "hostIdentifier", "isArchived")
           VALUES
               (1, $1, 'prod-web-01', 'prod-web-01', 'host-01', FALSE),
               (1, $1, 'retired-web-99', 'retired-web-99', 'host-99', TRUE)
           RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;

    // Build viewer-scoped executor (identical to Ask AI) AND shared-report autonomous executor
    let exec = PgClickHouseToolExecutor::new(
        pool.clone(),
        None,
        ToolCallerContext {
            project_id,
            user_id: Some(alice_id),
            ai_run_id: None,
            allow_mutations: false,
            shared_report_of: None,
        },
    )
    .with_viewer_resource_access(Arc::clone(&service), owner_props(project_id, alice_id));

    // --- Assertions across all upgraded PG tools ---

    // get_on_call_status: active schedule roster, layer fallback, and policy resolution
    let oc_sched = call_json(
        &exec,
        project_id,
        "get_on_call_status",
        json!({ "scheduleId": sched_active_id.to_string() }),
    )
    .await?;
    assert_eq!(oc_sched["rows"][0]["onCallNow"], json!("Alice OnCall"));
    assert_eq!(oc_sched["rows"][0]["nextUp"], json!(bob_address));

    let oc_fallback = call_json(
        &exec,
        project_id,
        "get_on_call_status",
        json!({ "scheduleId": sched_layer_id.to_string() }),
    )
    .await?;
    assert_eq!(oc_fallback["rows"][0]["onCallNow"], json!("Carol Layer"));

    let oc_policy = call_json(
        &exec,
        project_id,
        "get_on_call_status",
        json!({ "onCallPolicyId": policy_id.to_string() }),
    )
    .await?;
    assert_eq!(oc_policy["policyName"], json!("Tier 1 Pager"));
    let policy_text = oc_policy.to_string();
    assert!(policy_text.contains("Alice OnCall"), "{policy_text}");
    assert!(policy_text.contains(&bob_address), "{policy_text}");
    assert!(!policy_text.contains("Bob Backup"), "{policy_text}");
    assert!(policy_text.contains("Core SRE"), "{policy_text}");

    // query_on_call_policies: ordered escalation chain
    let policies = call_json(
        &exec,
        project_id,
        "query_on_call_policies",
        json!({ "onCallPolicyId": policy_id.to_string() }),
    )
    .await?;
    assert_eq!(policies["rows"][0]["escalationRuleCount"], json!(1));
    let chain = policies["rows"][0]["escalationChain"].to_string();
    assert!(chain.contains("Primary Weekly"), "{chain}");
    assert!(chain.contains(&bob_address), "{chain}");
    assert!(!chain.contains("Bob Backup"), "{chain}");
    assert!(chain.contains("Core SRE"), "{chain}");

    // query_on_call_pages: excludes Test Page, includes notifiedUsers, and hides private incidents on shared report
    let pages = call_json(
        &exec,
        project_id,
        "query_on_call_pages",
        json!({ "onCallPolicyId": policy_id.to_string() }),
    )
    .await?;
    assert_eq!(
        pages["count"],
        json!(4),
        "Test Page must be excluded: {pages}"
    );
    let pages_by_alert = call_json(
        &exec,
        project_id,
        "query_on_call_pages",
        json!({ "alertId": alert_priv_id.to_string() }),
    )
    .await?;
    assert_eq!(pages_by_alert["count"], json!(1));
    let pub_page = pages["rows"]
        .as_array()
        .and_then(|a| a.iter().find(|r| r["id"] == json!(pub_log_id.to_string())))
        .ok_or("missing public page")?;
    assert!(
        pub_page["notified"].to_string().contains("Alice OnCall"),
        "{pub_page}"
    );

    let shared_exec = PgClickHouseToolExecutor::new(
        pool.clone(),
        None,
        ToolCallerContext {
            project_id,
            user_id: None,
            ai_run_id: None,
            allow_mutations: false,
            shared_report_of: Some(inc_pub_id),
        },
    );
    let shared_pages =
        call_json(&shared_exec, project_id, "query_on_call_pages", json!({})).await?;
    assert_eq!(
        shared_pages["count"],
        json!(2),
        "private incident and private alert pages must be excluded from shared report: {shared_pages}"
    );
    assert!(
        !shared_pages.to_string().contains("Private Security Alert")
            && !shared_pages.to_string().contains("Confidential Breach"),
        "{shared_pages}"
    );

    // query_cloud_resource: requires cloudResourceId and returns rich tags/metadata/relationships
    let missing_cr = exec
        .execute_observability_tool(&project_id.to_string(), "query_cloud_resource", &Map::new())
        .await;
    assert!(
        missing_cr.is_err(),
        "query_cloud_resource without ID must error"
    );
    let cr = call_json(
        &exec,
        project_id,
        "query_cloud_resource",
        json!({ "cloudResourceId": cloud_res_id.to_string() }),
    )
    .await?;
    assert_eq!(cr["resource"]["tags"]["team"], json!("payments"));
    assert_eq!(cr["resource"]["metadata"]["engine"], json!("postgres"));
    assert_eq!(
        cr["resource"]["relationships"][0]["target"],
        json!("vpc-123")
    );
    assert_eq!(cr["resource"]["healthSeverity"], json!("Warning"));

    // query_cloud_accounts: provider + search filters
    let accts = call_json(
        &exec,
        project_id,
        "query_cloud_accounts",
        json!({ "provider": "aws", "search": "prod" }),
    )
    .await?;
    assert_eq!(accts["count"], json!(1));
    assert_eq!(accts["rows"][0]["id"], json!(cloud_acct_id.to_string()));

    // query_scheduled_maintenance
    let maint = call_json(
        &exec,
        project_id,
        "query_scheduled_maintenance",
        json!({ "scheduledMaintenanceId": maint_id.to_string() }),
    )
    .await?;
    assert_eq!(maint["rows"][0]["title"], json!("Postgres 17 Upgrade"));
    assert_eq!(maint["rows"][0]["state"], json!("Scheduled"));

    // query_status_pages & announcements
    let sps = call_json(&exec, project_id, "query_status_pages", json!({})).await?;
    assert_eq!(sps["count"], json!(2));
    assert!(
        sps.to_string().contains("\"visibility\":\"Private\""),
        "{sps}"
    );
    let pub_sp = sps["rows"]
        .as_array()
        .and_then(|a| a.iter().find(|r| r["id"] == json!(sp_id.to_string())))
        .ok_or("missing public status page")?;
    assert_eq!(pub_sp["resourceCount"], json!(1));
    assert_eq!(pub_sp["subscriberCount"], json!(1));
    let anns = call_json(
        &exec,
        project_id,
        "query_status_page_announcements",
        json!({ "withinDays": 7 }),
    )
    .await?;
    assert_eq!(anns["count"], json!(1));

    // query_runbooks & query_workflows (with steps + recentRuns)
    let rbs = call_json(
        &exec,
        project_id,
        "query_runbooks",
        json!({ "runbookId": runbook_id.to_string() }),
    )
    .await?;
    assert_eq!(rbs["rows"][0]["stepCount"], json!(1));
    assert_eq!(
        rbs["rows"][0]["recentRuns"][0]["status"],
        json!("Completed")
    );

    let wfs = call_json(
        &exec,
        project_id,
        "query_workflows",
        json!({ "workflowId": workflow_id.to_string(), "includeSteps": true }),
    )
    .await?;
    assert_eq!(wfs["rows"][0]["stepCount"], json!(1));
    assert_eq!(wfs["rows"][0]["recentRuns"][0]["status"], json!("Success"));

    // query_teams: accepted members only
    let teams = call_json(
        &exec,
        project_id,
        "query_teams",
        json!({ "teamId": team_id.to_string() }),
    )
    .await?;
    assert_eq!(teams["rows"][0]["memberCount"], json!(1));
    assert_eq!(
        teams["rows"][0]["members"][0]["name"],
        json!("Alice OnCall")
    );

    // query_security_cases & query_security_playbooks
    let cases = call_json(
        &exec,
        project_id,
        "query_security_cases",
        json!({ "status": "open", "entity": "198.51.100.7" }),
    )
    .await?;
    assert_eq!(cases["count"], json!(1));
    assert_eq!(cases["rows"][0]["priority"], json!("High"));

    let playbooks = call_json(&exec, project_id, "query_security_playbooks", json!({})).await?;
    assert_eq!(playbooks["rows"][0]["stepCount"], json!(1));

    // Data Security tools: dataType filter, severity/status, externalOnly, proposals which=pending
    let stores = call_json(
        &exec,
        project_id,
        "query_data_stores",
        json!({ "sensitivity": "High", "exposure": "Public", "dataType": "Social Security" }),
    )
    .await?;
    assert_eq!(stores["count"], json!(1));
    assert_eq!(stores["rows"][0]["id"], json!(ds_id.to_string()));

    let issues = call_json(
        &exec,
        project_id,
        "query_data_security_issues",
        json!({ "status": "Open", "severity": "Critical", "checkId": "s3-public-read" }),
    )
    .await?;
    assert_eq!(issues["count"], json!(1));
    assert_eq!(issues["rows"][0]["dataStoreName"], json!("Customers S3"));

    let access = call_json(
        &exec,
        project_id,
        "query_data_store_access",
        json!({ "dataStoreId": ds_id.to_string(), "externalOnly": true }),
    )
    .await?;
    assert_eq!(access["count"], json!(1));
    assert_eq!(
        access["rows"][0]["principal"],
        json!("arn:aws:iam::999999999999:root")
    );

    let proposals = call_json(
        &exec,
        project_id,
        "query_data_security_proposals",
        json!({ "which": "pending", "dataSecurityIssueId": dsi_id.to_string() }),
    )
    .await?;
    assert_eq!(proposals["count"], json!(1));
    assert_eq!(
        proposals["rows"][0]["title"],
        json!("Block S3 Public Access")
    );

    // RUM, Code Repositories, SLOs, AI Insights, Top Exceptions, Telemetry Resources
    let rums = call_json(
        &exec,
        project_id,
        "query_rum_applications",
        json!({ "nameSearch": "checkout" }),
    )
    .await?;
    assert_eq!(rums["rows"][0]["id"], json!(rum_id.to_string()));

    let repos = call_json(&exec, project_id, "list_code_repositories", json!({})).await?;
    assert_eq!(repos["rows"][0]["organizationName"], json!("acme"));

    let slos = call_json(
        &exec,
        project_id,
        "query_slos",
        json!({ "sloStatus": "Breached", "nameSearch": "Checkout" }),
    )
    .await?;
    assert_eq!(slos["count"], json!(1));
    assert_eq!(slos["slos"][0]["id"], json!(slo_id.to_string()));

    let insights = call_json(
        &exec,
        project_id,
        "query_ai_insights",
        json!({ "serviceId": service_id.to_string(), "status": "Open", "lookbackDays": 7 }),
    )
    .await?;
    assert_eq!(insights["count"], json!(1));
    assert_eq!(
        insights["insights"][0]["serviceName"],
        json!("checkout-api")
    );

    let excs = call_json(
        &exec,
        project_id,
        "top_exceptions",
        json!({ "serviceId": service_id.to_string(), "lastSeenWithinHours": 24 }),
    )
    .await?;
    assert_eq!(
        excs["count"],
        json!(1),
        "stale 10-day exception must be filtered: {excs}"
    );
    assert_eq!(
        excs["exceptions"][0]["exceptionType"],
        json!("TimeoutError")
    );

    let resources = call_json(
        &exec,
        project_id,
        "query_telemetry_resources",
        json!({ "resourceType": "Host", "search": "prod-web", "includeArchived": false }),
    )
    .await?;
    assert_eq!(resources["count"], json!(1));
    assert_eq!(resources["resources"][0]["id"], json!(host_id.to_string()));

    let with_archived = call_json(
        &exec,
        project_id,
        "query_telemetry_resources",
        json!({ "resourceType": "Host", "includeArchived": true }),
    )
    .await?;
    assert_eq!(with_archived["count"], json!(2));

    // Additional list/filter/not-found parity branches across all upgraded PG read tools
    let all_policies = call_json(&exec, project_id, "query_on_call_policies", json!({})).await?;
    assert_eq!(all_policies["count"], json!(1));
    let missing_policy = call_json(
        &exec,
        project_id,
        "query_on_call_policies",
        json!({ "onCallPolicyId": Uuid::new_v4().to_string() }),
    )
    .await?;
    assert_eq!(missing_policy["count"], json!(0));

    let all_oc = call_json(&exec, project_id, "get_on_call_status", json!({})).await?;
    assert_eq!(all_oc["count"], json!(2));
    let missing_oc_pol = call_json(
        &exec,
        project_id,
        "get_on_call_status",
        json!({ "onCallPolicyId": Uuid::new_v4().to_string() }),
    )
    .await?;
    assert_eq!(missing_oc_pol["count"], json!(0));

    let pages_by_inc = call_json(
        &exec,
        project_id,
        "query_on_call_pages",
        json!({
            "incidentId": inc_pub_id.to_string(),
            "startTime": (Utc::now() - Duration::hours(1)).to_rfc3339(),
            "endTime": (Utc::now() + Duration::hours(1)).to_rfc3339(),
        }),
    )
    .await?;
    assert_eq!(pages_by_inc["count"], json!(1));

    let missing_cr = exec
        .execute_observability_tool(
            &project_id.to_string(),
            "query_cloud_resource",
            &map_of(json!({ "cloudResourceId": Uuid::new_v4().to_string() })),
        )
        .await;
    assert!(missing_cr.is_err());

    let acct_by_id = call_json(
        &exec,
        project_id,
        "query_cloud_accounts",
        json!({ "cloudAccountRecordId": cloud_acct_id.to_string() }),
    )
    .await?;
    assert_eq!(acct_by_id["count"], json!(1));

    let maint_list = call_json(
        &exec,
        project_id,
        "query_scheduled_maintenance",
        json!({ "pastDays": 1, "upcomingDays": 7 }),
    )
    .await?;
    assert_eq!(maint_list["count"], json!(1));

    let sp_by_id = call_json(
        &exec,
        project_id,
        "query_status_pages",
        json!({ "statusPageId": sp_id.to_string() }),
    )
    .await?;
    assert_eq!(sp_by_id["count"], json!(1));

    let anns_by_sp = call_json(
        &exec,
        project_id,
        "query_status_page_announcements",
        json!({ "statusPageId": sp_id.to_string() }),
    )
    .await?;
    assert!(anns_by_sp["rows"].is_array());

    assert_eq!(
        call_json(&exec, project_id, "query_runbooks", json!({})).await?["count"],
        json!(1)
    );
    assert_eq!(
        call_json(&exec, project_id, "query_workflows", json!({})).await?["count"],
        json!(1)
    );
    assert_eq!(
        call_json(&exec, project_id, "query_teams", json!({})).await?["count"],
        json!(1)
    );

    let sc_none = call_json(
        &exec,
        project_id,
        "query_security_cases",
        json!({ "status": "closed", "entity": "nobody" }),
    )
    .await?;
    assert_eq!(sc_none["count"], json!(0));

    let ds_by_id = call_json(
        &exec,
        project_id,
        "query_data_stores",
        json!({ "dataStoreId": ds_id.to_string(), "provider": "AWS", "name": "Customers" }),
    )
    .await?;
    assert_eq!(ds_by_id["count"], json!(1));
    let ds_miss = call_json(
        &exec,
        project_id,
        "query_data_stores",
        json!({ "dataType": "nonexistent-type" }),
    )
    .await?;
    assert_eq!(ds_miss["count"], json!(0));

    let dsi_by_id = call_json(
        &exec,
        project_id,
        "query_data_security_issues",
        json!({ "dataSecurityIssueId": dsi_id.to_string(), "dataStoreId": ds_id.to_string() }),
    )
    .await?;
    assert_eq!(dsi_by_id["count"], json!(1));

    let access_principal = call_json(
        &exec,
        project_id,
        "query_data_store_access",
        json!({ "principal": "internal-reader" }),
    )
    .await?;
    assert_eq!(access_principal["count"], json!(1));

    for (which, expected) in [
        ("applied", 1),
        ("all", 2),
        ("approved", 0),
        ("rejected", 0),
        ("CustomStatus", 0),
    ] {
        let p = call_json(
            &exec,
            project_id,
            "query_data_security_proposals",
            json!({ "which": which }),
        )
        .await?;
        assert_eq!(p["count"], json!(expected), "which={which}");
    }

    let rum_by_id = call_json(
        &exec,
        project_id,
        "query_rum_applications",
        json!({ "rumApplicationId": rum_id.to_string() }),
    )
    .await?;
    assert_eq!(rum_by_id["count"], json!(1));

    let repos_search = call_json(
        &exec,
        project_id,
        "list_code_repositories",
        json!({ "search": "checkout" }),
    )
    .await?;
    assert_eq!(repos_search["count"], json!(1));

    let slo_by_id = call_json(
        &exec,
        project_id,
        "query_slos",
        json!({ "sloId": slo_id.to_string(), "includeArchived": true }),
    )
    .await?;
    assert_eq!(slo_by_id["count"], json!(1));
    let slos_all_archived = call_json(
        &exec,
        project_id,
        "query_slos",
        json!({ "includeArchived": true, "skip": 1 }),
    )
    .await?;
    assert_eq!(slos_all_archived["count"], json!(1));

    let insight_by_skip =
        call_json(&exec, project_id, "query_ai_insights", json!({ "skip": 1 })).await?;
    assert_eq!(insight_by_skip["count"], json!(1));

    let excs_skip = call_json(
        &exec,
        project_id,
        "top_exceptions",
        json!({ "includeResolved": true, "skip": 1 }),
    )
    .await?;
    assert_eq!(excs_skip["count"], json!(1));

    let res_by_id = call_json(
        &exec,
        project_id,
        "query_telemetry_resources",
        json!({ "resourceType": "Host", "resourceId": host_id.to_string() }),
    )
    .await?;
    assert_eq!(res_by_id["count"], json!(1));
    let res_all_kinds = call_json(
        &exec,
        project_id,
        "query_telemetry_resources",
        json!({ "skip": 0, "limit": 50 }),
    )
    .await?;
    assert!(res_all_kinds["count"].as_u64().unwrap_or(0) >= 2);
    let unknown_kind = call_json(
        &exec,
        project_id,
        "query_telemetry_resources",
        json!({ "resourceType": "UnknownKind" }),
    )
    .await?;
    assert_eq!(unknown_kind["count"], json!(0));

    // Non-matching filter branches across security/data/SLO/insight tools
    assert_eq!(
        call_json(
            &exec,
            project_id,
            "query_data_stores",
            json!({ "sensitivity": "Low" })
        )
        .await?["count"],
        json!(0)
    );
    assert_eq!(
        call_json(
            &exec,
            project_id,
            "query_data_stores",
            json!({ "exposure": "Private" })
        )
        .await?["count"],
        json!(0)
    );
    assert_eq!(
        call_json(
            &exec,
            project_id,
            "query_data_stores",
            json!({ "provider": "Azure" })
        )
        .await?["count"],
        json!(0)
    );
    assert_eq!(
        call_json(
            &exec,
            project_id,
            "query_data_stores",
            json!({ "name": "nonexistent" })
        )
        .await?["count"],
        json!(0)
    );
    assert_eq!(
        call_json(
            &exec,
            project_id,
            "query_data_security_issues",
            json!({ "status": "Resolved" })
        )
        .await?["count"],
        json!(0)
    );
    assert_eq!(
        call_json(
            &exec,
            project_id,
            "query_data_security_issues",
            json!({ "severity": "Low" })
        )
        .await?["count"],
        json!(0)
    );
    assert_eq!(
        call_json(
            &exec,
            project_id,
            "query_data_store_access",
            json!({ "principal": "no-such-principal" })
        )
        .await?["count"],
        json!(0)
    );
    assert_eq!(
        call_json(
            &exec,
            project_id,
            "query_slos",
            json!({ "sloStatus": "AtRisk", "nameSearch": "none" })
        )
        .await?["count"],
        json!(0)
    );
    assert_eq!(
        call_json(
            &exec,
            project_id,
            "query_ai_insights",
            json!({ "insightId": Uuid::new_v4().to_string(), "status": "Resolved" })
        )
        .await?["count"],
        json!(0)
    );
    assert_eq!(
        call_json(
            &exec,
            project_id,
            "query_security_cases",
            json!({ "securityCaseId": Uuid::new_v4().to_string() })
        )
        .await?["count"],
        json!(0)
    );

    Ok(())
}

#[tokio::test]
async fn r3_t5_05_ch_read_tools_and_change_commits_match_node_mcp_parity() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (ch_db, clickhouse) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&[
            "LogItemV3",
            "MetricItemV3",
            "SpanItemV3",
            "ChangeEventV1",
        ])
        .await?
    );
    let server = ch_db.server();
    let ch_client: Arc<dyn ou_ai::ClickHouseQueryClient> = Arc::new(
        HttpClickHouseQueryClient::new(
            server.base_url.clone(),
            server.username.clone(),
            server.password.clone(),
            ch_db.database(),
        )?
        .with_native_client(clickhouse.clone()),
    );
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: ENCRYPTION_SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));

    let project_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'ChParity', $1) RETURNING "_id""#,
    )
    .bind(format!("ch-parity-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let checkout_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Service" (version, "projectId", name, slug) VALUES (1, $1, 'checkout', 'checkout') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let billing_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Service" (version, "projectId", name, slug) VALUES (1, $1, 'billing', 'billing') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;

    // Seed newly-seen TelemetryException + overlapping ScheduledMaintenance for recent_changes
    let maint_state_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ScheduledMaintenanceState" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Ongoing', 'ongoing', '#f59e0b', 1) RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance"
               (version, "projectId", title, slug, "currentScheduledMaintenanceStateId", "startsAt", "endsAt")
           VALUES (1, $1, 'Active Cache Maintenance', 'cache-maint', $2, NOW() - INTERVAL '30 minutes', NOW() + INTERVAL '30 minutes')"#,
    )
    .bind(project_id)
    .bind(maint_state_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TelemetryException"
               (version, "projectId", "primaryEntityId", "exceptionType", message, fingerprint,
                "occuranceCount", "isResolved", "firstSeenAt", "lastSeenAt")
           VALUES (1, $1, $2, 'NullPointerException', 'cart missing', 'fp-new-exc', 5, FALSE, NOW() - INTERVAL '10 minutes', NOW())"#,
    )
    .bind(project_id)
    .bind(checkout_id)
    .execute(&pool)
    .await?;

    // Seed Monitor + MonitorStatus + MonitorStatusTimeline for recent_changes monitorTransitions
    let mon_status_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, priority, "isOfflineState")
           VALUES (1, $1, 'Offline', 'offline', '#ef4444', 2, TRUE) RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let mon_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Monitor" (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
           VALUES (1, $1, 'Checkout Healthcheck', 'checkout-hc', 'API', $2) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(mon_status_id)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatusTimeline"
               (version, "projectId", "monitorId", "monitorStatusId", "startsAt", "rootCause")
           VALUES (1, $1, $2, $3, NOW() - INTERVAL '5 minutes', '503 Service Unavailable')"#,
    )
    .bind(project_id)
    .bind(mon_id)
    .bind(mon_status_id)
    .execute(&pool)
    .await?;

    // Seed connected GitLab repo for get_change_details shipped commits
    let conn_id = Uuid::new_v4();
    let conn_row = map_of(json!({
        "_id": conn_id.to_string(),
        "projectId": project_id.to_string(),
        "provider": "GitLab",
        "hostUrl": "https://gitlab.example",
        "accountLogin": "ci-bot",
        "credentials": json!({ "token": "glpat-parity", "username": "ci-bot" }).to_string(),
        "isReachableFromServer": true,
    }));
    let root = InteractionProps::root();
    let conn_table = find_table("CodeRepositoryConnection").ok_or("CodeRepositoryConnection")?;
    service
        .create(conn_table, conn_row, &root, Vec::new())
        .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository"
               (version, "projectId", name, slug, "repositoryHostedAt", "organizationName",
                "repositoryName", "mainBranchName", "codeRepositoryConnectionId")
           VALUES (1, $1, 'checkout', 'checkout', 'GitLab', 'acme', 'checkout', 'main', $2)"#,
    )
    .bind(project_id)
    .bind(conn_id)
    .execute(&pool)
    .await?;

    let now = Utc::now();
    // Pin t2 to :10s of a minute boundary so +0s..+4s samples never straddle a 1-minute bucket.
    let minute_anchor = DateTime::from_timestamp((now.timestamp() / 60) * 60, 0).unwrap_or(now);
    let t1 = minute_anchor - Duration::minutes(15) + Duration::seconds(10);
    let t2 = minute_anchor - Duration::minutes(5) + Duration::seconds(10);
    let cloud_res_uuid = Uuid::new_v4().to_string();

    // Seed LogItemV3 rows with distinct attributes + severities
    clickhouse
        .insert_json_each_row_bytes(
            "LogItemV3",
            ndjson(&[
                ch_row(
                    project_id,
                    checkout_id,
                    json!({
                        "time": ch_time(t2),
                        "timeUnixNano": nanos(t2),
                        "severityText": "Error",
                        "severityNumber": 17,
                        "body": "payment declined",
                        "traceId": "trace-pay-1",
                        "attributes": { "http.route": "/pay" },
                        "entityKeys": [],
                    }),
                ),
                ch_row(
                    project_id,
                    checkout_id,
                    json!({
                        "time": ch_time(t2),
                        "timeUnixNano": nanos(t2),
                        "severityText": "Info",
                        "severityNumber": 9,
                        "body": "health check ok",
                        "traceId": "trace-health-1",
                        "attributes": { "http.route": "/health" },
                        "entityKeys": [],
                    }),
                ),
            ])
            .as_bytes(),
        )
        .await?;

    // Seed MetricItemV3: gauge samples for quantiles/groupBy, host CPU auto-split, explicit Histogram, ExponentialHistogram
    let mut metric_rows = Vec::new();
    for (idx, val) in [10.0_f64, 20.0, 30.0, 40.0, 100.0].into_iter().enumerate() {
        let ts = t2 + Duration::seconds(idx as i64);
        metric_rows.push(ch_row(
            project_id,
            checkout_id,
            json!({
                "name": "checkout.latency_ms",
                "metricPointType": "Gauge",
                "time": ch_time(ts),
                "timeUnixNano": nanos(ts),
                "value": val,
                "attributes": { "env": "prod", "region": if idx < 3 { "us-east" } else { "eu-west" } },
            }),
        ));
    }
    // Non-matching env=staging sample (must be filtered by attributes)
    metric_rows.push(ch_row(
        project_id,
        checkout_id,
        json!({
            "name": "checkout.latency_ms",
            "metricPointType": "Gauge",
            "time": ch_time(t2),
            "timeUnixNano": nanos(t2),
            "value": 9999.0,
            "attributes": { "env": "staging", "region": "us-east" },
        }),
    ));
    // Host CPU auto-splitting by `state`
    metric_rows.push(ch_row(
        project_id,
        checkout_id,
        json!({
            "name": "system.cpu.utilization",
            "metricPointType": "Gauge",
            "time": ch_time(t2),
            "timeUnixNano": nanos(t2),
            "value": 0.72,
            "attributes": { "state": "user" },
        }),
    ));
    metric_rows.push(ch_row(
        project_id,
        checkout_id,
        json!({
            "name": "system.cpu.utilization",
            "metricPointType": "Gauge",
            "time": ch_time(t2),
            "timeUnixNano": nanos(t2),
            "value": 0.14,
            "attributes": { "state": "system" },
        }),
    ));
    // OTLP Explicit Histogram: 50 samples in [0,10], 50 samples in (10,100], sum=2750, count=100
    metric_rows.push(ch_row(
        project_id,
        checkout_id,
        json!({
            "name": "http.request.duration",
            "metricPointType": "Histogram",
            "time": ch_time(t2),
            "timeUnixNano": nanos(t2),
            "count": 100,
            "sum": 2750.0,
            "min": 1.0,
            "max": 95.0,
            "explicitBounds": [10.0, 100.0],
            "bucketCounts": [50, 50, 0],
            "attributes": {},
        }),
    ));
    // OTLP Exponential Histogram: scale=0 (base=2), offset=2 -> buckets [4,8], [8,16]
    metric_rows.push(ch_row(
        project_id,
        checkout_id,
        json!({
            "name": "db.query.duration",
            "metricPointType": "ExponentialHistogram",
            "time": ch_time(t2),
            "timeUnixNano": nanos(t2),
            "count": 10,
            "sum": 80.0,
            "min": 4.0,
            "max": 15.0,
            "scale": 0,
            "zeroCount": 0,
            "positiveOffset": 2,
            "positiveBucketCounts": [5, 5],
            "negativeOffset": 0,
            "negativeBucketCounts": [],
            "attributes": {},
        }),
    ));
    clickhouse
        .insert_json_each_row_bytes("MetricItemV3", ndjson(&metric_rows).as_bytes())
        .await?;

    // Seed SpanItemV3 (root + child spans across two services)
    let make_span = |svc: Uuid, name: &str, kind: &str, status: i32, dur_ms: i64, is_root: bool| {
        let end = t2 + Duration::milliseconds(dur_ms);
        ch_row(
            project_id,
            svc,
            json!({
                "primaryEntityType": "OpenTelemetry",
                "startTime": ch_time(t2),
                "endTime": ch_time(end),
                "startTimeUnixNano": nanos(t2),
                "endTimeUnixNano": nanos(end),
                "durationUnixNano": dur_ms * 1_000_000,
                "traceId": "0af7651916cd43dd8448eb211c80319c",
                "spanId": format!("{:016x}", Uuid::new_v4().as_u128() as u64),
                "parentSpanId": if is_root { Value::Null } else { json!("1111111111111111") },
                "statusCode": status,
                "statusMessage": "",
                "name": name,
                "kind": kind,
                "hasException": status == 2,
                "isRootSpan": is_root,
                "events": "[]",
                "links": "[]",
                "attributes": {},
                "entityKeys": [],
            }),
        )
    };
    clickhouse
        .insert_json_each_row_bytes(
            "SpanItemV3",
            ndjson(&[
                make_span(
                    checkout_id,
                    "POST /checkout",
                    "SPAN_KIND_SERVER",
                    2,
                    420,
                    true,
                ),
                make_span(checkout_id, "SELECT cart", "SPAN_KIND_CLIENT", 1, 15, false),
                make_span(billing_id, "POST /charge", "SPAN_KIND_SERVER", 1, 90, true),
            ])
            .as_bytes(),
        )
        .await?;

    // Seed ChangeEventV1: previous deploy (BASE_SHA), current deploy (HEAD_SHA), cloud change,
    // non-SHA commit change, and unmatched-repo change
    let prev_change_id = Uuid::new_v4();
    let curr_change_id = Uuid::new_v4();
    let cloud_change_id = Uuid::new_v4();
    let bad_sha_change_id = Uuid::new_v4();
    let unmatched_repo_change_id = Uuid::new_v4();
    clickhouse
        .insert_json_each_row_bytes(
            "ChangeEventV1",
            ndjson(&[
                ch_row(
                    project_id,
                    checkout_id,
                    json!({
                        "_id": prev_change_id.to_string(),
                        "time": ch_time(t1),
                        "timeUnixNano": nanos(t1),
                        "primaryEntityType": "Service",
                        "eventType": "deployment",
                        "title": "Deploy checkout v1",
                        "description": "Previous release",
                        "attributes": {
                            "source": "github",
                            "vcs.ref.head.revision": BASE_SHA,
                            "vcs.repository.url.full": "https://gitlab.example/acme/checkout",
                            "deployment.environment.name": "production"
                        },
                    }),
                ),
                ch_row(
                    project_id,
                    checkout_id,
                    json!({
                        "_id": curr_change_id.to_string(),
                        "time": ch_time(t2),
                        "timeUnixNano": nanos(t2),
                        "primaryEntityType": "Service",
                        "eventType": "deployment",
                        "title": "Deploy checkout v2",
                        "description": "Increased DB pool",
                        "attributes": {
                            "source": "github",
                            "vcs.ref.head.revision": HEAD_SHA,
                            "vcs.repository.url.full": "https://gitlab.example/acme/checkout",
                            "deployment.environment.name": "production"
                        },
                    }),
                ),
                ch_row(
                    project_id,
                    billing_id,
                    json!({
                        "_id": cloud_change_id.to_string(),
                        "time": ch_time(t2),
                        "timeUnixNano": nanos(t2),
                        "primaryEntityType": "CloudResource",
                        "eventType": "config",
                        "title": "Modified RDS parameter group",
                        "description": "CloudTrail event",
                        "attributes": {
                            "source": "cloud",
                            "cloud.provider": "aws",
                            "cloud.account.id": "111122223333",
                            "oneuptime.resource.id": cloud_res_uuid
                        },
                    }),
                ),
                ch_row(
                    project_id,
                    checkout_id,
                    json!({
                        "_id": bad_sha_change_id.to_string(),
                        "time": ch_time(t2),
                        "timeUnixNano": nanos(t2),
                        "primaryEntityType": "Service",
                        "eventType": "deployment",
                        "title": "Non-SHA release",
                        "description": "Tag release",
                        "attributes": {
                            "vcs.ref.head.revision": "v1.2.3-rc1"
                        },
                    }),
                ),
                ch_row(
                    project_id,
                    billing_id,
                    json!({
                        "_id": unmatched_repo_change_id.to_string(),
                        "time": ch_time(t2),
                        "timeUnixNano": nanos(t2),
                        "primaryEntityType": "Service",
                        "eventType": "deployment",
                        "title": "Unconnected repo deploy",
                        "description": "Other repo",
                        "attributes": {
                            "vcs.ref.head.revision": HEAD_SHA,
                            "vcs.repository.url.full": "https://github.com/other/unconnected"
                        },
                    }),
                ),
            ])
            .as_bytes(),
        )
        .await?;

    let code_commits = Arc::new(CodeHostCommits::new(Arc::clone(&service)).with_code_hosts(
        CodeHosts::new(Arc::clone(&service), Arc::new(MockGitLabChangeTransport)),
    ));
    let exec = ProjectScopedToolExecutor::new(pool.clone(), Some(Arc::clone(&ch_client)))
        .with_code_commits(Some(Arc::clone(&code_commits)));

    // 1. search_logs attributes filter
    let logs = call_json(
        &exec,
        project_id,
        "search_logs",
        json!({ "attributes": { "http.route": "/pay" } }),
    )
    .await?;
    assert_eq!(logs["count"], json!(1), "{logs}");
    assert_eq!(logs["logs"][0]["body"], json!("payment declined"));

    // 2. log_histogram severityTexts filter
    let hist = call_json(
        &exec,
        project_id,
        "log_histogram",
        json!({ "severityTexts": ["Error"] }),
    )
    .await?;
    assert_eq!(hist["count"], json!(1), "{hist}");
    assert_eq!(hist["buckets"][0]["severityText"], json!("Error"));

    // 3. query_metrics: attributes, P50 vs P95 vs Avg, groupBy, host CPU auto-split, OTLP Histograms
    let m_p50 = call_json(
        &exec,
        project_id,
        "query_metrics",
        json!({
            "metricName": "checkout.latency_ms",
            "aggregationType": "P50",
            "attributes": { "env": "prod" }
        }),
    )
    .await?;
    let m_p95 = call_json(
        &exec,
        project_id,
        "query_metrics",
        json!({
            "metricName": "checkout.latency_ms",
            "aggregationType": "P95",
            "attributes": { "env": "prod" }
        }),
    )
    .await?;
    let p50_val = m_p50["metrics"][0]["value"].as_f64().ok_or("missing p50")?;
    let p95_val = m_p95["metrics"][0]["value"].as_f64().ok_or("missing p95")?;
    assert!(
        p50_val < 50.0 && p95_val > 70.0 && p95_val < 200.0,
        "expected prod-only distinct quantiles (not staging 9999 or avg): p50={p50_val}, p95={p95_val}"
    );
    assert!(m_p50["metrics"][0]["bucket"].is_string());

    let m_grouped = call_json(
        &exec,
        project_id,
        "query_metrics",
        json!({
            "metricName": "checkout.latency_ms",
            "aggregationType": "Avg",
            "attributes": { "env": "prod" },
            "groupBy": ["region"]
        }),
    )
    .await?;
    assert_eq!(
        m_grouped["count"],
        json!(2),
        "expected 2 regions: {m_grouped}"
    );

    let cpu_auto = call_json(
        &exec,
        project_id,
        "query_metrics",
        json!({ "metricName": "system.cpu.utilization", "aggregationType": "Avg" }),
    )
    .await?;
    assert_eq!(
        cpu_auto["count"],
        json!(2),
        "system.cpu.utilization must auto-split by state: {cpu_auto}"
    );
    assert_eq!(cpu_auto["groupBy"], json!(["state"]));

    let otlp_hist_p95 = call_json(
        &exec,
        project_id,
        "query_metrics",
        json!({ "metricName": "http.request.duration", "aggregationType": "P95" }),
    )
    .await?;
    let hist_p95 = otlp_hist_p95["metrics"][0]["value"]
        .as_f64()
        .ok_or("missing hist p95")?;
    assert!(
        (80.0..=100.0).contains(&hist_p95),
        "OTLP Histogram P95 should interpolate near 91: {hist_p95}"
    );

    let otlp_exp_p50 = call_json(
        &exec,
        project_id,
        "query_metrics",
        json!({ "metricName": "db.query.duration", "aggregationType": "P50" }),
    )
    .await?;
    let exp_p50 = otlp_exp_p50["metrics"][0]["value"]
        .as_f64()
        .ok_or("missing exp hist p50")?;
    assert!(
        (7.0..=9.0).contains(&exp_p50),
        "OTLP ExponentialHistogram P50 should interpolate near 8: {exp_p50}"
    );

    // 4. query_traces: groupBy, metric, rootOnly
    let traces_by_svc = call_json(
        &exec,
        project_id,
        "query_traces",
        json!({ "groupBy": "primaryEntityId", "metric": "errorCount", "rootOnly": true }),
    )
    .await?;
    assert_eq!(traces_by_svc["count"], json!(2), "{traces_by_svc}");
    assert_eq!(
        traces_by_svc["traces"][0]["serviceId"],
        json!(checkout_id.to_string()),
        "checkout (1 error) must sort ahead of billing (0 errors)"
    );
    assert_eq!(
        traces_by_svc["traces"][0]["spanCount"],
        json!(1),
        "child span excluded by rootOnly"
    );

    let traces_by_kind = call_json(
        &exec,
        project_id,
        "query_traces",
        json!({ "groupBy": "kind", "metric": "p99Duration" }),
    )
    .await?;
    assert_eq!(traces_by_kind["count"], json!(2));

    // 5. recent_changes: resolved serviceName, newExceptions, scheduledMaintenance, cloud filters
    let rc_all = call_json(&exec, project_id, "recent_changes", json!({})).await?;
    assert!(
        rc_all["changeEvents"].to_string().contains("checkout"),
        "expected resolved serviceName in changeEvents: {rc_all}"
    );
    assert_eq!(
        rc_all["newExceptions"][0]["exceptionType"],
        json!("NullPointerException")
    );
    assert_eq!(
        rc_all["scheduledMaintenance"][0]["title"],
        json!("Active Cache Maintenance")
    );
    assert_eq!(
        rc_all["monitorTransitions"][0]["monitor"],
        json!("Checkout Healthcheck")
    );
    assert_eq!(rc_all["monitorTransitions"][0]["status"], json!("Offline"));

    let rc_cloud = call_json(
        &exec,
        project_id,
        "recent_changes",
        json!({ "cloudResourceId": cloud_res_uuid, "cloudAccountId": "111122223333" }),
    )
    .await?;
    assert_eq!(rc_cloud["changeEvents"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        rc_cloud["changeEvents"][0]["changeId"],
        json!(cloud_change_id.to_string())
    );

    // 6. get_change_details: resolves connected repo, finds BASE_SHA, returns shipped commits & files
    let details = call_json(
        &exec,
        project_id,
        "get_change_details",
        json!({ "changeId": curr_change_id.to_string() }),
    )
    .await?;
    assert_eq!(
        details["change"]["serviceName"],
        json!("checkout"),
        "{details}"
    );
    assert_eq!(
        details["code"]["repository"],
        json!("acme/checkout"),
        "{details}"
    );
    assert_eq!(details["code"]["baseCommitSha"], json!("1111111"));
    assert_eq!(details["code"]["commits"][0]["author"], json!("Alice SRE"));
    assert_eq!(
        details["code"]["files"][0]["path"],
        json!("src/checkout/pool.rs")
    );

    // Additional ClickHouse filter, aggregation, trace, and change-details edge branches
    let logs_full = call_json(
        &exec,
        project_id,
        "search_logs",
        json!({
            "severityTexts": ["Error"],
            "bodySearchText": "payment",
            "traceId": "trace-pay-1",
            "serviceId": checkout_id.to_string(),
        }),
    )
    .await?;
    assert_eq!(logs_full["count"], json!(1));

    let hist_filtered = call_json(
        &exec,
        project_id,
        "log_histogram",
        json!({
            "bodySearchText": "payment",
            "serviceId": checkout_id.to_string(),
            "startTime": (Utc::now() - Duration::hours(48)).to_rfc3339(),
            "endTime": Utc::now().to_rfc3339(),
        }),
    )
    .await?;
    assert_eq!(hist_filtered["count"], json!(1));

    // Metrics discovery (no metricName) + all scalar/histogram aggregations + invalid agg
    let m_all = call_json(
        &exec,
        project_id,
        "query_metrics",
        json!({ "entityId": checkout_id.to_string() }),
    )
    .await?;
    assert!(m_all["count"].as_u64().unwrap_or(0) >= 2);
    for agg in ["Min", "Max", "Sum", "Count", "P75", "P90", "P99"] {
        let m = call_json(
            &exec,
            project_id,
            "query_metrics",
            json!({ "metricName": "checkout.latency_ms", "aggregationType": agg }),
        )
        .await?;
        assert!(m["count"].as_u64().unwrap_or(0) >= 1, "agg={agg}");
    }
    for hist_agg in ["Avg", "Sum", "Count", "Min", "Max"] {
        let mh = call_json(
            &exec,
            project_id,
            "query_metrics",
            json!({ "metricName": "http.request.duration", "aggregationType": hist_agg }),
        )
        .await?;
        assert_eq!(mh["count"], json!(1), "hist_agg={hist_agg}");
    }
    assert!(exec
        .execute_observability_tool(
            &project_id.to_string(),
            "query_metrics",
            &map_of(
                json!({ "metricName": "checkout.latency_ms", "aggregationType": "InvalidAgg" })
            ),
        )
        .await
        .is_err());

    // Traces groupBy + metric combinations + invalid args
    for (gb, metric_name) in [
        ("statusCode", "count"),
        ("isRootSpan", "avgDuration"),
        ("name", "minDuration"),
        ("name", "maxDuration"),
        ("name", "p50Duration"),
        ("name", "p90Duration"),
        ("name", "p95Duration"),
    ] {
        let t = call_json(
            &exec,
            project_id,
            "query_traces",
            json!({
                "groupBy": gb,
                "metric": metric_name,
                "serviceId": checkout_id.to_string(),
                "nameSearchText": "checkout",
                "hasException": true,
            }),
        )
        .await?;
        assert_eq!(t["count"], json!(1), "gb={gb} metric={metric_name}");
    }
    assert!(exec
        .execute_observability_tool(
            &project_id.to_string(),
            "query_traces",
            &map_of(json!({ "groupBy": "badField" })),
        )
        .await
        .is_err());
    assert!(exec
        .execute_observability_tool(
            &project_id.to_string(),
            "query_traces",
            &map_of(json!({ "metric": "badMetric" })),
        )
        .await
        .is_err());

    // recent_changes scoped by serviceId + limitPerSource
    let rc_svc = call_json(
        &exec,
        project_id,
        "recent_changes",
        json!({ "serviceId": checkout_id.to_string(), "limitPerSource": 1 }),
    )
    .await?;
    assert_eq!(rc_svc["changeEvents"].as_array().map(Vec::len), Some(1));

    // get_change_details missing ID error & unknown ID empty answer
    assert!(exec
        .execute_observability_tool(&project_id.to_string(), "get_change_details", &Map::new())
        .await
        .is_err());
    let missing_change = call_json(
        &exec,
        project_id,
        "get_change_details",
        json!({ "changeId": Uuid::new_v4().to_string() }),
    )
    .await?;
    assert_eq!(missing_change["count"], json!(0));

    let bad_sha = call_json(
        &exec,
        project_id,
        "get_change_details",
        json!({ "changeId": bad_sha_change_id.to_string() }),
    )
    .await?;
    assert!(
        bad_sha["codeNote"]
            .as_str()
            .is_some_and(|s| s.contains("not a commit SHA")),
        "{bad_sha}"
    );
    let unmatched = call_json(
        &exec,
        project_id,
        "get_change_details",
        json!({ "changeId": unmatched_repo_change_id.to_string() }),
    )
    .await?;
    assert!(
        unmatched["codeNote"]
            .as_str()
            .is_some_and(|s| s.contains("No repository connected")),
        "{unmatched}"
    );

    Ok(())
}
