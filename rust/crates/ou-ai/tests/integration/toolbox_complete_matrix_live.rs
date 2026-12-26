//! Comprehensive live PG + ClickHouse coverage tests for `#16196` (`AI-P2-3`):
//! - `toolbox/pg_tools.rs` & `toolbox/pg_viewer_reads.rs` (all PG read tools unscoped & viewer-scoped)
//! - `toolbox/executor.rs` (every read/write/run-only dispatch arm, `ProjectScopedToolExecutor`,
//!   timeout, read-only guard, `ChSelectQuery` scoping & company AI chat privacy)
//! - `toolbox/action_tools.rs`, `data_obs_and_rules.rs`,
//!   `rollback_and_code_writes.rs`, `clickhouse_tools.rs`, `clickhouse_analytics.rs`, `backends.rs`
//! - `resource_telemetry.rs` (all 16 `RESOURCE_KINDS`, viewer-scoped lookups, grouped trend
//!   truncation, `DatabaseServerEndpoint`, cloud environments, and every validation refusal)

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_ai::agentic::ObservabilityToolExecutor;
use ou_ai::cloud_live_read::{CloudLiveReadOutcome, CloudLiveReadRequest, CloudLiveReader};
use ou_ai::telemetry_read_scope::TelemetryScope;
use ou_ai::toolbox::{
    BranchCommitResult, ClickHouseQueryClient, CodeWriteBackend, CommitToBranchRequest,
    HttpClickHouseQueryClient, OpenPullRequestRequest, OpenedPullRequestResult,
    PgClickHouseToolExecutor, ProjectScopedToolExecutor, ToolCallerContext,
    TOOL_CREATES_NOT_WIRED_MESSAGE,
};
use ou_db_ch::{compute_entity_key, key_for_host};
use ou_db_pg::{
    InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::record_defaults::{self, told};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn args(val: Value) -> Map<String, Value> {
    val.as_object().cloned().unwrap_or_default()
}

fn caller(project_id: Uuid, user_id: Option<Uuid>, allow_mutations: bool) -> ToolCallerContext {
    ToolCallerContext {
        project_id,
        user_id,
        ai_run_id: None,
        allow_mutations,
        shared_report_of: None,
    }
}

fn owner_props(project_id: Uuid, user_id: Uuid) -> InteractionProps {
    InteractionProps {
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        user_tenant_access_permission: HashMap::from([(
            project_id.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
        )]),
        ..InteractionProps::default()
    }
}

fn viewer_props(project_id: Uuid, user_id: Uuid, perms: &[&str]) -> InteractionProps {
    InteractionProps {
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        user_tenant_access_permission: HashMap::from([(
            project_id.to_string(),
            UserTenantAccessPermission {
                permissions: perms.iter().map(|p| UserPermission::allow(*p)).collect(),
                is_sso_sign_in_awaited: false,
            },
        )]),
        ..InteractionProps::default()
    }
}

#[derive(Debug)]
struct ScriptCloudLiveReader {
    ok: bool,
}

#[async_trait]
impl CloudLiveReader for ScriptCloudLiveReader {
    async fn read(&self, req: CloudLiveReadRequest) -> CloudLiveReadOutcome {
        if self.ok {
            CloudLiveReadOutcome {
                ok: true,
                display_command: req.command,
                output: "{\"Reservations\":[]}".to_string(),
                error_message: None,
                is_truncated: false,
                redaction_count: 0,
            }
        } else {
            CloudLiveReadOutcome {
                ok: false,
                display_command: req.command,
                output: String::new(),
                error_message: Some("AWS STS AccessDenied".to_string()),
                is_truncated: false,
                redaction_count: 0,
            }
        }
    }
}

#[derive(Debug)]
struct SlowClickHouse;

#[async_trait]
impl ClickHouseQueryClient for SlowClickHouse {
    async fn query_json_rows(&self, _sql: &str) -> Result<Vec<Value>, String> {
        tokio::time::sleep(Duration::from_millis(200)).await;
        Ok(Vec::new())
    }
}

#[derive(Debug)]
struct StubCodeWriter;

#[async_trait]
impl CodeWriteBackend for StubCodeWriter {
    async fn open_pull_request(
        &self,
        req: OpenPullRequestRequest,
    ) -> Result<OpenedPullRequestResult, String> {
        Ok(OpenedPullRequestResult {
            pull_request_number: 77,
            pull_request_url: format!(
                "https://github.com/{}/{}/pull/77",
                req.organization_name, req.repository_name
            ),
            branch_name: "ai/fix-77".to_string(),
            commit_sha: "abc1234567890".to_string(),
        })
    }

    async fn commit_to_branch(
        &self,
        req: CommitToBranchRequest,
    ) -> Result<BranchCommitResult, String> {
        Ok(BranchCommitResult {
            branch_name: req.branch_name,
            commit_sha: "abc1234567890".to_string(),
            commit_url: None,
        })
    }
}

async fn seed_project_and_user(pool: &PgPool, tag: &str) -> TestResult<(Uuid, Uuid)> {
    let project_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug, "enableAi")
           VALUES (1, $1, $2, TRUE) RETURNING "_id""#,
    )
    .bind(format!("Toolbox {tag}"))
    .bind(format!("tb-{tag}-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?;
    let user_slug = format!("alice-{tag}-{}", Uuid::new_v4().simple());
    let user_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "User" (version, name, email, slug, "isEmailVerified", "isMasterAdmin")
           VALUES (1, 'Alice', $1, $2, TRUE, FALSE) RETURNING "_id""#,
    )
    .bind(format!("{user_slug}@tb.test"))
    .bind(&user_slug)
    .fetch_one(pool)
    .await?;
    Ok((project_id, user_id))
}

fn ch_ts(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S%.6f").to_string()
}

fn ndjson(rows: &[Value]) -> String {
    rows.iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

fn base_ch_row(project: Uuid, entity: Uuid, extra: Value) -> Value {
    let mut row = json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": project.to_string(),
        "primaryEntityId": entity.to_string(),
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": Utc::now().format("%Y-%m-%d %H:%M:%S").to_string(),
    });
    if let (Value::Object(map), Value::Object(add)) = (&mut row, extra) {
        map.extend(add);
    }
    row
}

// ============================================================================
// Test 1: All PG read tools (unscoped + viewer-scoped + ProjectScoped + errors)
// ============================================================================

#[tokio::test]
async fn toolbox_read_and_viewer_scoped_matrix_live_pg_ch() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    crate::shared_reads::install();
    let (ch_db, ch) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&[
            "LogItemV3",
            "MetricItemV3",
            "SpanItemV3",
            "SecurityEventItemV1",
            "ThreatIntelIndicatorItemV1",
            "ProfileItemV3",
            "ProfileSampleItemV3",
            "MetricBaselineHourly",
            "ChangeEventV1",
        ])
        .await?
    );
    let server = ch_db.server();
    let ch_client: Arc<dyn ClickHouseQueryClient> = Arc::new(
        HttpClickHouseQueryClient::new(
            server.base_url.clone(),
            server.username.clone(),
            server.password.clone(),
            ch_db.database(),
        )?
        .with_native_client(ch.clone()),
    );

    let (project_id, user_id) = seed_project_and_user(&pool, "reads").await?;
    let pstr = project_id.to_string();

    // Seed core operational & observability tables so every PG read tool returns real rows.
    let inc_state_created: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentState" (version, "projectId", name, slug, "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", color)
           VALUES (1, $1, 'Investigating', 'inv', 1, TRUE, FALSE, FALSE, '#ff0000') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let inc_sev: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, "order", color)
           VALUES (1, $1, 'SEV1', 'sev1', 1, '#ff0000') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let inc_pub: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Incident" (version, "projectId", title, slug, description, "rootCause", "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix", "isPrivate", "declaredAt")
           VALUES (1, $1, 'Checkout Outage', 'checkout-outage', '500 errors', 'DB lock', $2, $3, 1, 'INC-1', FALSE, NOW()) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(inc_state_created)
    .bind(inc_sev)
    .fetch_one(&pool)
    .await?;
    let inc_priv: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Incident" (version, "projectId", title, slug, description, "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix", "isPrivate", "declaredAt")
           VALUES (1, $1, 'Private Security Incident', 'private-security-incident', 'secret', $2, $3, 2, 'INC-2', TRUE, NOW()) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(inc_state_created)
    .bind(inc_sev)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentStateTimeline" (version, "projectId", "incidentId", "incidentStateId", "rootCause", "isOwnerNotified", "startsAt")
           VALUES (1, $1, $2, $3, 'DB lock', TRUE, NOW())"#,
    )
    .bind(project_id)
    .bind(inc_pub)
    .bind(inc_state_created)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentFeed" (version, "projectId", "incidentId", "incidentFeedEventType", "feedInfoInMarkdown", "displayColor")
           VALUES (1, $1, $2, 'IncidentCreated', 'Incident opened', '#ff0000')"#,
    )
    .bind(project_id)
    .bind(inc_pub)
    .execute(&pool)
    .await?;

    let alert_state: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AlertState" (version, "projectId", name, "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", color)
           VALUES (1, $1, 'Triggered', 1, TRUE, FALSE, FALSE, '#ff0000') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let alert_sev: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AlertSeverity" (version, "projectId", name, slug, "order", color)
           VALUES (1, $1, 'Critical', 'crit', 1, '#ff0000') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let alert_pub: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Alert" (version, "projectId", title, description, "rootCause", "currentAlertStateId", "alertSeverityId", "alertNumber", "alertNumberWithPrefix", "isPrivate")
           VALUES (1, $1, 'High Latency', 'p99 > 2s', 'GC pause', $2, $3, 1, 'ALT-1', FALSE) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(alert_state)
    .bind(alert_sev)
    .fetch_one(&pool)
    .await?;
    let alert_priv: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Alert" (version, "projectId", title, "currentAlertStateId", "alertSeverityId", "alertNumber", "alertNumberWithPrefix", "isPrivate")
           VALUES (1, $1, 'Private Alert', $2, $3, 2, 'ALT-2', TRUE) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(alert_state)
    .bind(alert_sev)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertStateTimeline" (version, "projectId", "alertId", "alertStateId", "rootCause", "isOwnerNotified", "startsAt")
           VALUES (1, $1, $2, $3, 'GC pause', TRUE, NOW())"#,
    )
    .bind(project_id)
    .bind(alert_pub)
    .bind(alert_state)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertFeed" (version, "projectId", "alertId", "alertFeedEventType", "feedInfoInMarkdown", "displayColor")
           VALUES (1, $1, $2, 'AlertCreated', 'Alert fired', '#ff0000')"#,
    )
    .bind(project_id)
    .bind(alert_pub)
    .execute(&pool)
    .await?;

    let mon_status: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, priority, "isOperationalState", color)
           VALUES (1, $1, 'Degraded', 'degraded', 2, FALSE, '#ffaa00') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let monitor_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Monitor" (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
           VALUES (1, $1, 'API Health', 'api-health', 'API', $2) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(mon_status)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatusTimeline" (version, "projectId", "monitorId", "monitorStatusId", "isOwnerNotified", "startsAt")
           VALUES (1, $1, $2, $3, TRUE, NOW())"#,
    )
    .bind(project_id)
    .bind(monitor_id)
    .bind(mon_status)
    .execute(&pool)
    .await?;

    let svc_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Service" (version, "projectId", name, slug)
           VALUES (1, $1, 'checkout-svc', 'checkout-svc') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjective" (version, "projectId", name, slug, "sliType", "targetPercentage", "atRiskThresholdPercentage", "windowType", "windowDays", "sloStatus", "currentSliPercentage", "errorBudgetRemainingPercentage", "currentBurnRate")
           VALUES (1, $1, 'Checkout 99.9%', 'checkout-slo', 'Availability', 99.9, 99, 'Rolling', 30, 'Healthy', 99.95, 50.0, 1.2)"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TelemetryException" (version, "projectId", "primaryEntityId", fingerprint, "exceptionType", message, "occuranceCount", "isResolved", "lastSeenAt")
           VALUES (1, $1, $2, 'fp-open', 'TimeoutError', 'DB timed out', 42, FALSE, NOW()),
                  (1, $1, $2, 'fp-res', 'OldError', 'fixed', 5, TRUE, NOW())"#,
    )
    .bind(project_id)
    .bind(svc_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIInsight" (version, "projectId", title, "insightType", status, severity, "triageSummaryMarkdown", "detailMarkdown", fingerprint, "firstSeenAt", "lastSeenAt", "occurrenceCount")
           VALUES (1, $1, 'Rising p99', 'Latency', 'Active', 'High', 'p99 doubled', 'details', 'fp-ins-1', NOW(), NOW(), 3)"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let inv_run_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "analysisTldr", "triggeredByIncidentId")
           VALUES (1, $1, 'Investigation', 'Completed', 'DB contention caused spike', $2) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(inc_pub)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRunEvent" (version, "projectId", "aiRunId", "eventType", "toolName", sequence, "resultSummary")
           VALUES (1, $1, $2, 'ToolResult', 'query_metrics', 1, '{"ok":true}'::jsonb)"#,
    )
    .bind(project_id)
    .bind(inv_run_id)
    .execute(&pool)
    .await?;
    let inv_alert_run_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "analysisTldr", "triggeredByAlertId")
           VALUES (1, $1, 'Investigation', 'Completed', 'Alert latency spike', $2) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(alert_pub)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRunEvent" (version, "projectId", "aiRunId", "eventType", "toolName", sequence, "resultSummary")
           VALUES (1, $1, $2, 'ToolResult', 'search_logs', 1, '{"ok":true}'::jsonb)"#,
    )
    .bind(project_id)
    .bind(inv_alert_run_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Probe" (version, "projectId", name, slug, key, "probeVersion", "connectionStatus", "isGlobalProbe")
           VALUES (1, $1, 'US-East Probe', $2, 'pk-1', '1.0.0', 'connected', FALSE),
                  (1, NULL, 'Global EU Probe', $3, 'pk-g1', '2.0.0', 'connected', TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("probe-{}", Uuid::new_v4().simple()))
    .bind(format!("gprobe-{}", Uuid::new_v4().simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Host" (version, "projectId", name, slug, "hostIdentifier")
           VALUES (1, $1, 'app-host-1', 'app-host-1', 'app-host-1.internal')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CloudAccount" (version, "projectId", name, provider, "accountId", environment)
           VALUES (1, $1, 'AWS Prod', 'aws', '123456789012', 'Production')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let cloud_resource_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CloudResource" (version, "projectId", name, slug, "resourceIdentifier", "cloudResourceKind", "cloudProvider", "cloudRegion")
           VALUES (1, $1, 'prod-rds', 'prod-rds', 'arn:aws:rds:us-east-1:123:db:prod', 'RdsInstance', 'aws', 'us-east-1') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" (version, "projectId", name, slug)
           VALUES (1, $1, 'Primary On-Call', 'primary-oc')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" (version, "projectId", name, slug)
           VALUES (1, $1, 'Weekly Rotation', 'weekly-rot')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPage" (version, "projectId", name, slug, "pageTitle")
           VALUES (1, $1, 'Public Status', $2, 'Acme Status')"#,
    )
    .bind(project_id)
    .bind(format!("sp-{}", Uuid::new_v4().simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageAnnouncement" (version, "projectId", title, description, "showAnnouncementAt")
           VALUES (1, $1, 'Planned Upgrade', 'Window tonight', NOW())"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Runbook" (version, "projectId", name, slug, "isEnabled")
           VALUES (1, $1, 'Restart API', 'restart-api', TRUE)"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Workflow" (version, "projectId", name, slug, "isEnabled")
           VALUES (1, $1, 'Notify Slack', 'notify-slack', TRUE)"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" (version, "projectId", name, slug)
           VALUES (1, $1, 'Platform SRE', 'platform-sre')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybook" (version, "projectId", name, trigger, "isEnabled", "runCount")
           VALUES (1, $1, 'Contain Brute Force', 'Manual', TRUE, 0)"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let ds_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DataStore" (version, "projectId", name, "storeKey", kind, provider)
           VALUES (1, $1, 'Analytics Bucket', 's3://analytics-tb', 'AWS S3 Bucket', 'AWS') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataStoreAccess" (version, "projectId", "dataStoreId", "accessKey", principal)
           VALUES (1, $1, $2, 'ak-1', 'arn:aws:iam::123:role/reader')"#,
    )
    .bind(project_id)
    .bind(ds_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (version, "projectId", name, slug, "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName")
           VALUES (1, $1, 'checkout', 'checkout-repo', 'GitHub', 'acme', 'checkout', 'main')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Seed one CH log row so search_logs + viewer service-name resolution executes!
    let log_row = base_ch_row(
        project_id,
        svc_id,
        json!({
            "time": ch_ts(Utc::now() - ChronoDuration::minutes(2)),
            "timeUnixNano": (Utc::now() - ChronoDuration::minutes(2)).timestamp_nanos_opt().unwrap_or(0),
            "severityText": "ERROR",
            "severityNumber": 17,
            "body": "database deadlock on checkout",
            "traceId": "0123456789abcdef0123456789abcdef",
            "spanId": "0123456789abcdef",
        }),
    );
    ch.insert_json_each_row_bytes("LogItemV3", ndjson(&[log_row]).as_bytes())
        .await?;

    // 1. Unscoped executor + shared_report_of private-record exclusion
    let mut shared_caller = caller(project_id, None, false);
    shared_caller.shared_report_of = Some(inc_pub);
    let unscoped =
        PgClickHouseToolExecutor::new(pool.clone(), Some(Arc::clone(&ch_client)), shared_caller);

    // A report on another incident is told of no private one.
    for (tool, id_key, id, told) in [
        ("get_incident_timeline", "incidentId", inc_priv, "Incident"),
        ("get_alert_timeline", "alertId", alert_priv, "Alert"),
    ] {
        let hidden = unscoped
            .execute_observability_tool(&pstr, tool, &args(json!({ id_key: id.to_string() })))
            .await?;
        assert_eq!(
            hidden.text,
            format!("{told} {id} was not found in this project.")
        );
        let unnamed = unscoped
            .execute_observability_tool(&pstr, tool, &args(json!({})))
            .await?;
        assert!(
            unnamed
                .text
                .starts_with(&format!("Error: {id_key} is required.")),
            "{}",
            unnamed.text
        );
    }

    let pg_read_calls: Vec<(&str, Value)> = vec![
        ("lookup_context", json!({ "type": "services" })),
        (
            "query_incidents",
            json!({ "state": "active", "createdWithinHours": 24 }),
        ),
        (
            "search_incidents",
            json!({ "searchText": "checkout is failing" }),
        ),
        (
            "get_incident_timeline",
            json!({ "incidentId": inc_pub.to_string() }),
        ),
        (
            "query_alerts",
            json!({ "state": "active", "createdWithinHours": 24 }),
        ),
        ("search_alerts", json!({ "searchText": "latency spike" })),
        (
            "get_alert_timeline",
            json!({ "alertId": alert_pub.to_string() }),
        ),
        (
            "query_monitors",
            json!({ "nameSearch": "API", "problemsOnly": true }),
        ),
        ("query_slos", json!({})),
        ("top_exceptions", json!({ "includeResolved": false })),
        ("top_exceptions", json!({ "includeResolved": true })),
        ("query_telemetry_resources", json!({})),
        (
            "query_telemetry_resources",
            json!({ "resourceType": "Host" }),
        ),
        ("query_ai_insights", json!({})),
        (
            "get_ai_investigation",
            json!({ "incidentId": inc_pub.to_string() }),
        ),
        (
            "get_ai_investigation",
            json!({ "alertId": alert_pub.to_string() }),
        ),
        ("query_rum_applications", json!({})),
        ("query_cloud_accounts", json!({})),
        (
            "query_cloud_resource",
            json!({ "cloudResourceId": cloud_resource_id.to_string() }),
        ),
        ("query_scheduled_maintenance", json!({})),
        ("query_on_call_policies", json!({})),
        ("get_on_call_status", json!({})),
        ("query_on_call_pages", json!({})),
        ("query_status_pages", json!({})),
        ("query_status_page_announcements", json!({})),
        ("query_runbooks", json!({})),
        ("query_workflows", json!({})),
        ("query_probes", json!({ "includeGlobalProbes": true })),
        ("query_teams", json!({})),
        ("query_security_cases", json!({})),
        ("query_security_playbooks", json!({})),
        ("query_data_stores", json!({})),
        ("query_data_security_issues", json!({})),
        ("query_data_store_access", json!({})),
        ("list_code_repositories", json!({})),
        ("find_workflow_components", json!({ "query": "webhook" })),
        ("check_workflow_draft", json!({ "nodes": [], "edges": [] })),
        ("recent_changes", json!({})),
        ("search_logs", json!({ "bodySearchText": "deadlock" })),
    ];

    for (tool, a) in &pg_read_calls {
        let out = unscoped
            .execute_observability_tool(&pstr, tool, &args(a.clone()))
            .await
            .map_err(|e| format!("unscoped {tool} failed: {e}"))?;
        assert!(out.success, "unscoped {tool} not success");
        if *tool == "query_slos" {
            assert!(
                out.text.contains("99.95"),
                "expected decoded currentSliPercentage: {}",
                out.text
            );
            assert!(
                out.text.contains("50.0"),
                "expected decoded errorBudgetRemainingPercentage: {}",
                out.text
            );
            assert!(
                out.text.contains("1.2"),
                "expected decoded currentBurnRate: {}",
                out.text
            );
        }
        if *tool == "top_exceptions" {
            assert!(
                out.text.contains(" | occurrences=42 | "),
                "expected decoded occuranceCount: {}",
                out.text
            );
        }
        if *tool == "search_logs" {
            assert!(
                out.text.contains("database deadlock on checkout"),
                "{}",
                out.text
            );
        }
        if *tool == "query_ai_insights" {
            assert!(
                out.text.contains("p99 doubled"),
                "expected triageSummaryMarkdown: {}",
                out.text
            );
        }
    }

    // Fallback errors when optional readers/backends are not wired + read-only + unknown + MCP
    assert!(unscoped
        .execute_observability_tool(&pstr, "who_is_told", &args(json!({})))
        .await
        .is_err());
    assert!(unscoped
        .execute_observability_tool(&pstr, "get_setup_health", &args(json!({})))
        .await
        .is_err());
    assert!(unscoped
        .execute_observability_tool(&pstr, "search_code", &args(json!({ "query": "foo" })))
        .await
        .is_err());
    assert!(unscoped
        .execute_observability_tool(&pstr, "list_mcp_tools", &args(json!({})))
        .await
        .is_err());
    assert!(unscoped
        .execute_observability_tool(&pstr, "create_incident", &args(json!({ "title": "no" })))
        .await
        .is_err());
    assert!(unscoped
        .execute_observability_tool(&pstr, "not_a_real_tool_xyz", &args(json!({})))
        .await
        .is_err());

    // 2. Viewer-scoped executor (ProjectOwner + restricted viewer) covering ALL 14 pg_viewer_reads methods!
    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let viewer_exec = PgClickHouseToolExecutor::new(
        pool.clone(),
        Some(Arc::clone(&ch_client)),
        caller(project_id, Some(user_id), false),
    )
    .with_viewer_resource_access(Arc::clone(&pg_service), owner_props(project_id, user_id))
    .with_record_writer(Arc::clone(&pg_service), owner_props(project_id, user_id));
    assert!(format!("{viewer_exec:?}").contains("ToolRecordWriter"));

    for (tool, a) in &pg_read_calls {
        let out = viewer_exec
            .execute_observability_tool(&pstr, tool, &args(a.clone()))
            .await
            .map_err(|e| format!("viewer {tool} failed: {e}"))?;
        assert!(out.success, "viewer {tool} not success");
    }
    // Seed a feature-flag SpanItemV3 pair so query_feature_flag_impact resolves Service names
    // under both unscoped and viewer-scoped executors!
    let now_ff = Utc::now();
    let ff_spans = vec![
        base_ch_row(
            project_id,
            svc_id,
            json!({
                "time": ch_ts(now_ff - ChronoDuration::minutes(5)),
                "startTimeUnixNano": (now_ff - ChronoDuration::minutes(5)).timestamp_nanos_opt().unwrap_or(0),
                "endTimeUnixNano": (now_ff - ChronoDuration::minutes(5) + ChronoDuration::milliseconds(40)).timestamp_nanos_opt().unwrap_or(0),
                "durationUnixNano": 40_000_000_i64,
                "traceId": "0123456789abcdef0123456789abcdef",
                "spanId": "1111111111111111",
                "name": "POST /checkout",
                "statusCode": 2,
                "attributes": { "feature_flag.key": "new-ui", "feature_flag.variant": "on" },
                "events": [{
                    "name": "feature_flag",
                    "attributes": { "feature_flag.key": "new-ui", "feature_flag.variant": "on" }
                }]
            }),
        ),
        base_ch_row(
            project_id,
            svc_id,
            json!({
                "time": ch_ts(now_ff - ChronoDuration::minutes(4)),
                "startTimeUnixNano": (now_ff - ChronoDuration::minutes(4)).timestamp_nanos_opt().unwrap_or(0),
                "endTimeUnixNano": (now_ff - ChronoDuration::minutes(4) + ChronoDuration::milliseconds(10)).timestamp_nanos_opt().unwrap_or(0),
                "durationUnixNano": 10_000_000_i64,
                "traceId": "abcdef0123456789abcdef0123456789",
                "spanId": "2222222222222222",
                "name": "POST /checkout",
                "statusCode": 1,
                "attributes": { "feature_flag.key": "new-ui", "feature_flag.variant": "off" },
                "events": [{
                    "name": "feature_flag",
                    "attributes": { "feature_flag.key": "new-ui", "feature_flag.variant": "off" }
                }]
            }),
        ),
    ];
    ch.insert_json_each_row_bytes("SpanItemV3", ndjson(&ff_spans).as_bytes())
        .await?;

    // Also hit viewer_query_probes with includeGlobalProbes=false, probe-picker fallback,
    // viewer_get_ai_investigation by alertId + missing, and viewer query_feature_flag_impact!
    let _ = viewer_exec
        .execute_observability_tool(
            &pstr,
            "query_probes",
            &args(json!({ "includeGlobalProbes": false })),
        )
        .await?;
    let picker_viewer = PgClickHouseToolExecutor::new(
        pool.clone(),
        Some(Arc::clone(&ch_client)),
        caller(project_id, Some(user_id), false),
    )
    .with_viewer_resource_access(
        Arc::clone(&pg_service),
        viewer_props(project_id, user_id, &["ReadMonitor"]),
    );
    let _ = picker_viewer
        .execute_observability_tool(&pstr, "query_probes", &args(json!({})))
        .await;
    let alert_inv = viewer_exec
        .execute_observability_tool(
            &pstr,
            "get_ai_investigation",
            &args(json!({ "alertId": alert_pub.to_string() })),
        )
        .await?;
    assert!(alert_inv.success && alert_inv.text.contains("Alert latency spike"));
    let ff_viewer = viewer_exec
        .execute_observability_tool(
            &pstr,
            "query_feature_flag_impact",
            &args(json!({ "flagKey": "new-ui", "onlyRegressions": true })),
        )
        .await?;
    assert!(ff_viewer.success);
    let ff_no_span_scope = viewer_exec.clone().with_telemetry_scopes(BTreeMap::new());
    assert!(ff_no_span_scope
        .execute_observability_tool(
            &pstr,
            "query_feature_flag_impact",
            &args(json!({ "flagKey": "new-ui" }))
        )
        .await
        .is_err());
    let _ = viewer_exec
        .execute_observability_tool(
            &pstr,
            "get_incident_timeline",
            &args(json!({ "incidentId": Uuid::new_v4().to_string() })),
        )
        .await;
    let _ = viewer_exec
        .execute_observability_tool(
            &pstr,
            "get_alert_timeline",
            &args(json!({ "alertId": Uuid::new_v4().to_string() })),
        )
        .await;

    // Restricted viewer with zero permissions -> RBAC denies simple_table_query & timelines cleanly
    let empty_viewer = PgClickHouseToolExecutor::new(
        pool.clone(),
        Some(Arc::clone(&ch_client)),
        caller(project_id, Some(user_id), false),
    )
    .with_viewer_resource_access(
        Arc::clone(&pg_service),
        viewer_props(project_id, user_id, &[]),
    );
    assert!(empty_viewer
        .execute_observability_tool(&pstr, "query_workflows", &args(json!({})))
        .await
        .is_err());
    let hidden_timeline = empty_viewer
        .execute_observability_tool(
            &pstr,
            "get_incident_timeline",
            &args(json!({ "incidentId": inc_pub.to_string() })),
        )
        .await?;
    // Who may read no incident at all is refused, whichever is asked for.
    assert!(
        !hidden_timeline.success && hidden_timeline.row_count.is_none(),
        "{hidden_timeline:?}"
    );
    let hidden_logs = empty_viewer
        .execute_observability_tool(&pstr, "search_logs", &args(json!({})))
        .await?;
    assert!(
        !hidden_logs.success && !hidden_logs.text.contains("deadlock"),
        "{hidden_logs:?}"
    );

    // 3. ProjectScopedToolExecutor + timeout + telemetry_scopes error path
    let scoped_exec = ProjectScopedToolExecutor::new(pool.clone(), Some(Arc::clone(&ch_client)));
    assert!(scoped_exec.has_clickhouse());
    assert!(scoped_exec.is_live_toolbox());
    assert!(scoped_exec.for_company_ai_chat_readers().is_some());
    assert!(scoped_exec
        .for_viewer(
            Arc::clone(&pg_service),
            owner_props(project_id, user_id),
            project_id
        )
        .is_some());
    assert!(scoped_exec
        .execute_observability_tool("not-a-uuid", "query_incidents", &args(json!({})))
        .await
        .is_err());
    let ok_scoped = scoped_exec
        .reading_company_ai_chats()
        .execute_observability_tool(&pstr, "query_incidents", &args(json!({})))
        .await?;
    assert!(ok_scoped.success);

    let timeout_exec = PgClickHouseToolExecutor::new(
        pool.clone(),
        Some(Arc::new(SlowClickHouse)),
        caller(project_id, None, false),
    )
    .with_timeout(Duration::from_millis(15));
    let indicators = args(json!({ "values": ["198.51.100.1"] }));
    let timeout_err = timeout_exec
        .execute_observability_tool(&pstr, "lookup_threat_intel", &indicators)
        .await
        .err()
        .ok_or("expected timeout")?;
    assert!(timeout_err.contains("timed out"));

    // Telemetry scope missing requested table fails closed with TELEMETRY_NOT_HELD_MESSAGE
    let empty_scopes: BTreeMap<String, TelemetryScope> = BTreeMap::new();
    let denied_scope_exec = PgClickHouseToolExecutor::new(
        pool.clone(),
        Some(Arc::clone(&ch_client)),
        caller(project_id, None, false),
    )
    .with_telemetry_scopes(empty_scopes);
    assert!(denied_scope_exec
        .execute_observability_tool(&pstr, "lookup_threat_intel", &indicators)
        .await
        .is_err());

    Ok(())
}

// ============================================================================
// Test 2: Write/action/setup/data-security/code/analytics edge matrix
// ============================================================================

#[tokio::test]
async fn toolbox_write_action_setup_and_analytics_edges_live_pg_ch() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    crate::shared_reads::install();
    let (ch_db, ch) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&[
            "LogItemV3",
            "MetricItemV3",
            "MetricItemAggMV1m",
            "MetricItemAggMV1m_mv",
            "SpanItemV3",
            "SecurityEventItemV1",
            "ThreatIntelIndicatorItemV1",
            "ProfileItemV3",
            "ProfileSampleItemV3",
            "MetricBaselineHourly",
        ])
        .await?
    );
    let server = ch_db.server();
    let ch_client: Arc<dyn ClickHouseQueryClient> = Arc::new(
        HttpClickHouseQueryClient::new(
            server.base_url.clone(),
            server.username.clone(),
            server.password.clone(),
            ch_db.database(),
        )?
        .with_native_client(ch.clone()),
    );
    let (project_id, user_id) = seed_project_and_user(&pool, "writes").await?;
    let pstr = project_id.to_string();

    let mut hooks = PgHookRegistry::new();
    record_defaults::register(&mut hooks, &pool)?;
    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let owner = owner_props(project_id, user_id);

    // Seed states, severities, agents, runners, cloud account, runbook, on-call policies, security case
    for (name, slug, ord, c, a, r) in [
        ("Created", "created", 1, true, false, false),
        ("Acknowledged", "ack", 2, false, true, false),
        ("Resolved", "res", 3, false, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentState" (version, "projectId", name, slug, "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", color)
               VALUES (1, $1, $2, $3, $4, $5, $6, $7, '#ff0000')"#,
        )
        .bind(project_id).bind(name).bind(slug).bind(ord).bind(c).bind(a).bind(r)
        .execute(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "AlertState" (version, "projectId", name, "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", color)
               VALUES (1, $1, $2, $3, $4, $5, $6, '#ff0000')"#,
        )
        .bind(project_id).bind(name).bind(ord).bind(c).bind(a).bind(r)
        .execute(&pool).await?;
    }
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, "order", color)
           VALUES (1, $1, 'SEV1', 'sev1', 1, '#ff0000'), (1, $1, 'SEV2', 'sev2', 2, '#ffaa00')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" (version, "projectId", name, slug, "order", color)
           VALUES (1, $1, 'Critical', 'crit', 1, '#ff0000')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    let cluster_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "KubernetesCluster" (version, "projectId", name, slug, "clusterIdentifier")
           VALUES (1, $1, 'prod-eks', 'prod-eks', 'prod-eks') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesAiAgent" (version, "projectId", "kubernetesClusterId", "connectionStatus", "agentVersion", "lastAliveAt")
           VALUES (1, $1, $2, 'connected', '2.0.0', NOW())"#,
    )
    .bind(project_id)
    .bind(cluster_id)
    .execute(&pool)
    .await?;
    let host_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Host" (version, "projectId", name, slug, "hostIdentifier")
           VALUES (1, $1, 'db-1', 'db-1', 'db-1.internal') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ResourceAiAgent" (version, "projectId", "resourceType", "resourceId", "resourceIdentifier", "connectionStatus", "agentVersion", "lastAliveAt")
           VALUES (1, $1, 'Host', $2, 'db-1.internal', 'connected', '2.0.0', NOW())"#,
    )
    .bind(project_id)
    .bind(host_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Runner" (version, "projectId", name, slug, key, "connectionStatus", "lastAlive")
           VALUES (1, $1, 'Build Runner', $2, 'rk-1', 'connected', NOW())"#,
    )
    .bind(project_id)
    .bind(format!("runner-{}", Uuid::new_v4().simple()))
    .execute(&pool)
    .await?;
    let cloud_acct_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CloudAccount" (version, "projectId", name, provider, "accountId", environment, "isAiInvestigationEnabled", "isAiLogReadEnabled", "aiRemediationMode")
           VALUES (1, $1, 'AWS Live', 'aws', '999888777666', 'Production', TRUE, TRUE, 'Ask') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let runbook_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Runbook" (version, "projectId", name, slug, "isEnabled", steps)
           VALUES (1, $1, 'Clear Cache', 'clear-cache', TRUE, '[{"id":"step-1","name":"Flush","type":"Shell","script":"echo ok"}]'::jsonb) RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let oc_active: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OnCallDutyPolicy" (version, "projectId", name, slug, "isArchived")
           VALUES (1, $1, 'SRE Primary', 'sre-prim', FALSE) RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let oc_archived: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OnCallDutyPolicy" (version, "projectId", name, slug, "isArchived")
           VALUES (1, $1, 'Old Policy', 'old-pol', TRUE) RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let sec_status: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "SecurityCaseStatus" (version, "projectId", name, slug, "order", "isNewStatus", color)
           VALUES (1, $1, 'New', 'new', 1, TRUE, '#ff0000') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let sec_prio: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "SecurityCasePriority" (version, "projectId", name, slug, "order", color)
           VALUES (1, $1, 'High', 'high', 1, '#ff0000') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let sec_case_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "SecurityCase" (version, "projectId", title, "securityCaseStatusId", "securityCasePriorityId", "caseNumber", "caseNumberWithPrefix")
           VALUES (1, $1, 'Suspicious login', $2, $3, 1, 'SEC-1') RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(sec_status)
    .bind(sec_prio)
    .fetch_one(&pool)
    .await?;

    // Unwired executor refuses mutations + setup actions with TOOL_CREATES_NOT_WIRED_MESSAGE
    let unwired =
        PgClickHouseToolExecutor::new(pool.clone(), None, caller(project_id, Some(user_id), true));
    let err = unwired
        .execute_observability_tool(&pstr, "create_incident", &args(json!({ "title": "x" })))
        .await
        .err()
        .ok_or("expected unwired err")?;
    assert_eq!(err, TOOL_CREATES_NOT_WIRED_MESSAGE);
    assert_eq!(
        unwired
            .execute_observability_tool(&pstr, "invite_people", &args(json!({})))
            .await
            .err()
            .as_deref(),
        Some(TOOL_CREATES_NOT_WIRED_MESSAGE)
    );
    // ClickHouse None returns clean errors for CH tools (and empty values short-circuits threat_intel)
    let ti_empty = unwired
        .execute_observability_tool(&pstr, "lookup_threat_intel", &args(json!({})))
        .await?;
    assert!(ti_empty.success && ti_empty.row_count == Some(0));
    for (ch_tool, tool_args) in [
        ("search_logs", json!({})),
        ("log_histogram", json!({})),
        ("query_metrics", json!({ "metricName": "cpu" })),
        ("baseline_anomaly", json!({ "metricName": "cpu" })),
        ("query_traces", json!({})),
        ("get_trace", json!({ "traceId": "abc" })),
        ("query_rum_web_vitals", json!({})),
        ("query_containers", json!({})),
        (
            "query_feature_flag_impact",
            json!({ "flagKey": "checkout" }),
        ),
        ("get_profile_hotspots", json!({})),
        ("search_security_events", json!({})),
        ("lookup_threat_intel", json!({ "values": ["1.2.3.4"] })),
    ] {
        assert!(
            unwired
                .execute_observability_tool(&pstr, ch_tool, &args(tool_args))
                .await
                .is_err(),
            "expected error for {ch_tool} without ClickHouse"
        );
    }

    // 1. list_command_targets + run_kubectl / run_infrastructure_command / cloud_live_read edges
    let targets = unwired
        .execute_observability_tool(&pstr, "list_command_targets", &args(json!({})))
        .await?;
    assert!(targets.success);
    assert!(targets.text.contains("prod-eks"));
    assert!(targets.text.contains("db-1.internal"));
    assert!(targets.text.contains("Build Runner"));

    assert!(unwired
        .execute_observability_tool(&pstr, "run_kubectl", &args(json!({})))
        .await
        .is_err());
    assert!(unwired
        .execute_observability_tool(
            &pstr,
            "run_kubectl",
            &args(json!({ "clusterId": cluster_id.to_string() })),
        )
        .await
        .is_err());
    assert!(unwired
        .execute_observability_tool(&pstr, "run_infrastructure_command", &args(json!({})))
        .await
        .is_err());

    // cloud_live_read: no reader -> failure; failing reader -> failure; succeeding reader -> ok
    let cloud_args = args(json!({
        "resourceType": "AwsAccount",
        "resourceId": cloud_acct_id.to_string(),
        "command": "cloud describe arn:aws:ec2:us-east-1:999888777666:instance/i-0123456789abcdef0",
    }));
    let no_reader_err = unwired
        .execute_observability_tool(&pstr, "run_infrastructure_command", &cloud_args)
        .await
        .err()
        .ok_or("expected no-reader err")?;
    assert!(no_reader_err.contains("does not read cloud accounts live"));

    let bad_cloud = PgClickHouseToolExecutor::new(
        pool.clone(),
        Some(Arc::clone(&ch_client)),
        caller(project_id, Some(user_id), true),
    )
    .with_cloud_live_reader(Arc::new(ScriptCloudLiveReader { ok: false }));
    assert!(bad_cloud
        .execute_observability_tool(&pstr, "run_infrastructure_command", &cloud_args)
        .await
        .is_err());

    let ok_cloud = PgClickHouseToolExecutor::new(
        pool.clone(),
        Some(Arc::clone(&ch_client)),
        caller(project_id, Some(user_id), true),
    )
    .with_cloud_live_reader(Arc::new(ScriptCloudLiveReader { ok: true }));
    let cloud_out = ok_cloud
        .execute_observability_tool(&pstr, "run_infrastructure_command", &cloud_args)
        .await?;
    assert!(cloud_out.success);
    assert!(cloud_out.text.contains("Reservations"));

    // 2. Wired write executor: incident / alert / notes / severity / investigation / runbook / on-call / sec case
    let exec = PgClickHouseToolExecutor::new(
        pool.clone(),
        Some(Arc::clone(&ch_client)),
        caller(project_id, Some(user_id), true),
    )
    .with_record_writer(Arc::clone(&pg_service), owner.clone())
    .with_code_writer(Arc::new(StubCodeWriter));

    let run = async |tool: &str, args: Value| told(&exec, project_id, tool, args).await;

    // A start that is neither of the two is refused. A severity the project does not have is no
    // reason to declare nothing: the first is taken, and the model is told which.
    let refused = run(
        "create_incident",
        json!({ "title": "Bad", "initialState": "bogus" }),
    )
    .await;
    assert_eq!(
        refused.err().as_deref(),
        Some("initialState must be \"acknowledged\" or \"resolved\". Leave it out for a new incident that pages its on-call policies.")
    );
    let took_the_first = run(
        "create_incident",
        json!({ "title": "Odd severity", "severityName": "NO_SUCH_SEV" }),
    )
    .await?;
    assert!(
        took_the_first.contains("(\"Odd severity\", severity SEV1)"),
        "{took_the_first}"
    );
    for (title, asked) in [
        (
            "Payments Down",
            json!({ "description": "502", "severityName": "SEV1" }),
        ),
        ("Pre-ack", json!({ "initialState": "acknowledged" })),
        ("Pre-res", json!({ "initialState": "resolved" })),
    ] {
        let mut asked = args(asked);
        asked.insert("title".to_string(), json!(title));
        run("create_incident", Value::Object(asked)).await?;
    }
    let starts: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT i.title, s.name FROM "Incident" i
             JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId" ORDER BY i.title"#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        starts,
        [
            ("Odd severity", "Created"),
            ("Payments Down", "Created"),
            ("Pre-ack", "Acknowledged"),
            ("Pre-res", "Resolved"),
        ]
        .map(|(title, state)| (title.to_string(), state.to_string()))
    );
    let inc_id: Uuid =
        sqlx::query_scalar(r#"SELECT "_id" FROM "Incident" WHERE title = 'Payments Down'"#)
            .fetch_one(&pool)
            .await?;

    for (tool, asked) in [
        ("acknowledge_incident", json!({ "incidentId": inc_id })),
        ("resolve_incident", json!({ "incidentId": inc_id })),
        (
            "create_incident_note",
            json!({ "incidentId": inc_id, "note": "Investigating root cause" }),
        ),
        (
            "post_incident_status_update",
            json!({ "incidentId": inc_id, "note": "Mitigated", "notifySubscribers": false }),
        ),
        (
            "change_incident_severity",
            json!({ "incidentId": inc_id, "severityName": "SEV2" }),
        ),
        (
            "create_alert",
            json!({ "title": "CPU Spike", "severityName": "Critical" }),
        ),
    ] {
        run(tool, asked)
            .await
            .map_err(|why| format!("{tool}: {why}"))?;
    }
    let turn_private = |is_private: bool| {
        sqlx::query(r#"UPDATE "Incident" SET "isPrivate" = $2 WHERE "_id" = $1"#)
            .bind(inc_id)
            .bind(is_private)
            .execute(&pool)
    };
    turn_private(true).await?;
    let refused = run(
        "post_incident_status_update",
        json!({ "incidentId": inc_id, "note": "Should refuse" }),
    )
    .await;
    assert!(
        refused
            .as_ref()
            .is_err_and(|why| why.starts_with("This incident is private")),
        "{refused:?}"
    );
    turn_private(false).await?;

    let alert_id: Uuid =
        sqlx::query_scalar(r#"SELECT "_id" FROM "Alert" WHERE title = 'CPU Spike'"#)
            .fetch_one(&pool)
            .await?;
    for (tool, asked) in [
        ("acknowledge_alert", json!({ "alertId": alert_id })),
        ("resolve_alert", json!({ "alertId": alert_id })),
        (
            "create_alert_note",
            json!({ "alertId": alert_id, "note": "Checked CPU graph" }),
        ),
    ] {
        run(tool, asked)
            .await
            .map_err(|why| format!("{tool}: {why}"))?;
    }

    // An investigation is about one record. The first is queued; while it runs, and for half an
    // hour after it is over, no other one is started.
    for asked in [
        json!({}),
        json!({ "incidentId": inc_id, "alertId": alert_id }),
    ] {
        let refused = run("start_investigation", asked).await;
        assert!(
            refused
                .as_ref()
                .is_err_and(|why| why.starts_with("Pass exactly one of incidentId or alertId")),
            "{refused:?}"
        );
    }
    let investigate = async || run("start_investigation", json!({ "incidentId": inc_id })).await;
    let queued = investigate().await?;
    assert!(
        queued.starts_with("Queued AI investigation run"),
        "{queued}"
    );
    let running = investigate().await?;
    assert!(running.contains("already queued or running"), "{running}");
    sqlx::query(r#"UPDATE "AIRun" SET status = 'Completed' WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let recent = investigate().await?;
    assert!(
        recent.starts_with("A recent AI investigation already exists for Incident"),
        "{recent}"
    );

    // A runbook for the incident, on-call for an incident only and never through an archived
    // policy, and a note on a security case.
    let started = run(
        "run_runbook",
        json!({ "runbookId": runbook_id, "incidentId": inc_id }),
    )
    .await?;
    assert!(
        started.starts_with("Started runbook \"Clear Cache\"."),
        "{started}"
    );
    for (asked, why) in [
        (
            json!({ "onCallDutyPolicyId": oc_archived, "incidentId": inc_id }),
            "On-call policy \"Old Policy\" is archived, so it pages no one. Unarchive it first, or page a different policy.",
        ),
        (
            json!({ "onCallDutyPolicyId": oc_active, "alertId": alert_id }),
            "incidentId is required. Use query_incidents to find it first.",
        ),
    ] {
        let refused = run("page_on_call_policy", asked).await;
        assert_eq!(refused.err().as_deref(), Some(why));
    }
    let paged = run(
        "page_on_call_policy",
        json!({ "onCallDutyPolicyId": oc_active, "incidentId": inc_id }),
    )
    .await?;
    assert!(
        paged.starts_with("Paged on-call policy \"SRE Primary\""),
        "{paged}"
    );
    let noted = run(
        "add_security_case_note",
        json!({ "securityCaseId": sec_case_id, "note": "Reviewed logs" }),
    )
    .await?;
    assert!(
        noted.starts_with("Added a note to SEC-1 Suspicious login (note "),
        "{noted}"
    );

    // 3. What an incident or an alert is linked to: a resource of each kind that is not there is
    // named with its ID, and never linked without a word.
    for (kind, noun) in [
        ("Host", "host"),
        ("Service", "service"),
        ("KubernetesCluster", "Kubernetes cluster"),
        ("DockerHost", "Docker host"),
        ("PodmanHost", "Podman host"),
        ("DockerSwarmCluster", "Docker Swarm cluster"),
        ("ProxmoxCluster", "Proxmox cluster"),
        ("OpenStackCloud", "OpenStack cloud"),
        ("VMwareVCenter", "VMware vCenter"),
        ("XcpNgPool", "XCP-ng pool"),
        ("CephCluster", "Ceph cluster"),
        ("StorageArray", "storage array"),
        ("IoTFleet", "IoT fleet"),
        ("DatabaseServer", "database server"),
        ("CloudResource", "cloud resource"),
        ("NetworkDevice", "network device"),
    ] {
        let missing = Uuid::new_v4();
        let named = json!([{ "resourceType": kind, "resourceId": missing }]);
        for (tool, argument, id) in [
            ("add_incident_affected_resources", "incidentId", inc_id),
            ("add_alert_affected_resources", "alertId", alert_id),
        ] {
            let refused = run(tool, json!({ (argument): id, "affectedResources": named })).await;
            assert_eq!(
                refused,
                Err(format!("Nothing was linked. No {noun} with ID {missing} that the current user may view exists in this project, so it was not linked."))
            );
        }
    }

    // Those that are there are linked, and what was left out is said.
    let seeded_svc: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Service" (version, "projectId", name, slug)
           VALUES (1, $1, 'Checkout API', $2) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(format!("checkout-api-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let seeded_host: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Host" (version, "projectId", name, slug, "hostIdentifier")
           VALUES (1, $1, 'web-01', $2, $2) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(format!("web-01-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let missing = Uuid::new_v4();
    let link = json!({
        "incidentId": inc_id,
        "affectedResources": [
            { "resourceType": "Service", "resourceId": seeded_svc },
            { "resourceType": "Host", "resourceId": seeded_host },
            { "resourceType": "Host", "resourceId": missing }
        ]
    });
    let linked = run("add_incident_affected_resources", link.clone()).await?;
    assert!(
        linked.contains("(\"Payments Down\") to host \"web-01\", service \"Checkout API\"."),
        "{linked}"
    );
    assert!(
        linked.contains(&format!("Not linked: No host with ID {missing} ")),
        "{linked}"
    );
    // Once more changes nothing.
    let again = run("add_incident_affected_resources", link).await?;
    assert!(
        again.contains("was linked to all of these already; nothing changed."),
        "{again}"
    );
    let links: (Vec<Uuid>, Vec<Uuid>) = sqlx::query_as(
        r#"SELECT ARRAY(SELECT "serviceId" FROM "IncidentService" WHERE "incidentId" = $1),
                  ARRAY(SELECT "hostId" FROM "IncidentHost" WHERE "incidentId" = $1)"#,
    )
    .bind(inc_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(links, (vec![seeded_svc], vec![seeded_host]));

    // A linked monitor stops its own checks: a person links one, no conversation does.
    for (tool, asked, start, rest) in [
        (
            "add_incident_affected_resources",
            json!({ "incidentId": inc_id, "affectedResources": [{ "resourceType": "UnknownThing", "resourceId": missing }] }),
            "Nothing was linked. resourceType ",
            " cannot be linked. Use one of: Host, NetworkDevice, ",
        ),
        (
            "add_alert_affected_resources",
            json!({ "alertId": alert_id, "affectedResources": [{ "resourceType": "Monitor", "resourceId": missing }] }),
            "Nothing was linked. OneUptime AI links no monitors: ",
            " They can link it in OneUptime, on the page of the incident or alert, under Affected Resources.",
        ),
    ] {
        let refused = run(tool, asked).await;
        assert!(
            refused
                .as_ref()
                .is_err_and(|why| why.starts_with(start) && why.contains(rest)),
            "{refused:?}"
        );
    }

    // 4. All 12 setup actions dispatched through run_setup_action with empty args must refuse
    //    cleanly (`!outcome.success`) with non-empty messaging and create zero unexpected rows.
    let monitors_before: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Monitor" WHERE "projectId" = $1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    let status_pages_before: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "StatusPage" WHERE "projectId" = $1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    let workflows_before: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Workflow" WHERE "projectId" = $1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    for setup_tool in [
        "invite_people",
        "set_up_paging",
        "add_to_on_call_policy",
        "apply_setup_health_fix",
        "set_how_to_reach_me",
        "create_workflow",
        "set_up_website_monitoring",
        "set_up_monitor",
        "set_up_service_monitor",
        "publish_status_page",
        "add_monitors_to_status_page",
        "set_up_slo",
    ] {
        let outcome = exec
            .execute_observability_tool(&pstr, setup_tool, &args(json!({})))
            .await?;
        assert!(
            !outcome.success,
            "{setup_tool} with empty {{}} args must fail validation/check, got success: {}",
            outcome.text
        );
        assert!(
            !outcome.text.is_empty(),
            "{setup_tool} returned empty refusal text"
        );
    }
    let monitors_after: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Monitor" WHERE "projectId" = $1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    let status_pages_after: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "StatusPage" WHERE "projectId" = $1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    let workflows_after: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Workflow" WHERE "projectId" = $1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        monitors_after, monitors_before,
        "empty setup actions must not create monitors"
    );
    assert_eq!(
        status_pages_after, status_pages_before,
        "empty setup actions must not create status pages"
    );
    assert_eq!(
        workflows_after, workflows_before,
        "empty setup actions must not create workflows"
    );

    // 5. Code write repo resolution: 0 repos -> error; 1 repo -> auto-picked; 2 repos -> ambiguity error
    let pr_args = args(json!({
        "title": "Fix leak",
        "description": "Masks token",
        "changes": [{ "filePath": "src/a.rs", "content": "fn main() {}" }]
    }));
    assert!(exec
        .execute_observability_tool(&pstr, "open_code_pull_request", &pr_args)
        .await
        .is_err());
    let repo1: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CodeRepository" (version, "projectId", name, slug, "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName")
           VALUES (1, $1, 'app-1', 'app-1', 'GitHub', 'acme', 'app-1', 'main') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let pr_ok = exec
        .execute_observability_tool(&pstr, "open_code_pull_request", &pr_args)
        .await?;
    assert!(pr_ok.success);
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (version, "projectId", name, slug, "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName")
           VALUES (1, $1, 'app-2', 'app-2', 'GitHub', 'acme', 'app-2', 'main')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let ambig = exec
        .execute_observability_tool(&pstr, "open_code_pull_request", &pr_args)
        .await
        .err()
        .ok_or("expected ambiguity error")?;
    assert!(ambig.contains("Multiple code repositories"));
    let commit_ok = exec
        .execute_observability_tool(
            &pstr,
            "commit_code_to_branch",
            &args(json!({
                "repositoryId": repo1.to_string(),
                "branchName": "fix/leak",
                "commitMessage": "Apply fix",
                "changes": [{ "filePath": "src/a.rs", "content": "fn main() {}" }]
            })),
        )
        .await?;
    assert!(commit_ok.success);

    // 6. Analytics & feature-flag time range / comparison window validation branches
    assert!(exec
        .execute_observability_tool(
            &pstr,
            "compare_profiles",
            &args(json!({ "changeTime": "not-a-timestamp" })),
        )
        .await
        .is_err());
    assert!(exec
        .execute_observability_tool(
            &pstr,
            "compare_profiles",
            &args(json!({
                "afterStartTime": "2026-01-02T00:00:00Z",
                "afterEndTime": "2026-01-01T00:00:00Z",
            })),
        )
        .await
        .is_err());
    assert!(exec
        .execute_observability_tool(
            &pstr,
            "compare_profiles",
            &args(json!({
                "afterStartTime": "2026-01-02T00:00:00Z",
                "afterEndTime": "2026-01-02T01:00:00Z",
                "beforeStartTime": "2026-01-02T00:00:00Z",
                "beforeEndTime": "2026-01-01T23:00:00Z",
            })),
        )
        .await
        .is_err());
    assert!(exec
        .execute_observability_tool(
            &pstr,
            "query_feature_flag_impact",
            &args(json!({ "flagKey": "new-ui", "startTime": "bad-ts" })),
        )
        .await
        .is_err());
    assert!(exec
        .execute_observability_tool(
            &pstr,
            "query_feature_flag_impact",
            &args(json!({
                "flagKey": "new-ui",
                "startTime": "2026-01-02T02:00:00Z",
                "endTime": "2026-01-02T01:00:00Z",
            })),
        )
        .await
        .is_err());

    // Execute remaining CH read tools against live CH (even with empty/seeded tables)
    let shop: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "RumApplication" (version, "projectId", name, slug, "appIdentifier")
           VALUES (1, $1, 'Shop', 'shop', 'shop') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let docker_host: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DockerHost" (version, "projectId", name, slug, "hostIdentifier")
           VALUES (1, $1, 'app-1', 'app-1', 'app-1') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    for (tool, a) in [
        ("log_histogram", json!({})),
        ("query_metrics", json!({ "metricName": "http.duration" })),
        ("baseline_anomaly", json!({ "metricName": "http.duration" })),
        ("query_traces", json!({})),
        (
            "get_trace",
            json!({ "traceId": "0123456789abcdef0123456789abcdef" }),
        ),
        (
            "query_rum_web_vitals",
            json!({ "rumApplicationId": shop.to_string() }),
        ),
        (
            "query_containers",
            json!({ "resourceType": "DockerHost", "resourceId": docker_host.to_string() }),
        ),
        ("query_feature_flag_impact", json!({ "flagKey": "new-ui" })),
        ("get_profile_hotspots", json!({})),
        ("compare_profiles", json!({ "windowMinutes": 30 })),
        (
            "get_profile_function",
            json!({ "functionName": "process_order" }),
        ),
        (
            "search_security_events",
            json!({ "severityNames": ["High"] }),
        ),
        ("security_event_summary", json!({})),
        (
            "security_entity_activity",
            json!({ "values": ["198.51.100.1"], "timeRangeMinutes": 60 }),
        ),
        (
            "lookup_threat_intel",
            json!({ "indicatorValue": "198.51.100.1" }),
        ),
    ] {
        let out = exec
            .execute_observability_tool(&pstr, tool, &args(a))
            .await
            .map_err(|e| format!("CH tool {tool} failed: {e}"))?;
        assert!(out.success, "CH tool {tool} failed");
    }

    Ok(())
}

// ============================================================================
// Test 3: query_resource_telemetry: all 16 kinds + viewer + validation
// ============================================================================

#[tokio::test]
async fn resource_telemetry_all_16_kinds_and_validation_edges_live_pg_ch() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    crate::shared_reads::install();
    let (ch_db, ch) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&["MetricItemV3", "LogItemV3", "SpanItemV3"])
            .await?
    );
    let server = ch_db.server();
    let ch_client: Arc<dyn ClickHouseQueryClient> = Arc::new(
        HttpClickHouseQueryClient::new(
            server.base_url.clone(),
            server.username.clone(),
            server.password.clone(),
            ch_db.database(),
        )?
        .with_native_client(ch.clone()),
    );
    let (project_id, user_id) = seed_project_and_user(&pool, "restel16").await?;
    let pstr = project_id.to_string();

    // Seed all 16 RESOURCE_KINDS in PG!
    let host_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Host" (version, "projectId", name, slug, "hostIdentifier")
           VALUES (1, $1, 'h1', 'h1', 'h1.prod') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let docker_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DockerHost" (version, "projectId", name, slug, "hostIdentifier", "isAiInvestigationEnabled", "aiRemediationMode")
           VALUES (1, $1, 'dh1', 'dh1', 'dh1.prod', TRUE, 'Ask') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let podman_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "PodmanHost" (version, "projectId", name, slug, "hostIdentifier", "isAiInvestigationEnabled", "aiRemediationMode")
           VALUES (1, $1, 'ph1', 'ph1', 'ph1.prod', TRUE, 'Ask') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let k8s_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "KubernetesCluster" (version, "projectId", name, slug, "clusterIdentifier")
           VALUES (1, $1, 'k1', 'k1', 'k1.prod') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let swarm_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DockerSwarmCluster" (version, "projectId", name, slug, "isAiInvestigationEnabled", "aiRemediationMode")
           VALUES (1, $1, 'sw1', 'sw1', TRUE, 'Ask') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let pve_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ProxmoxCluster" (version, "projectId", name, slug, "isAiInvestigationEnabled", "aiRemediationMode")
           VALUES (1, $1, 'pve1', 'pve1', TRUE, 'Ask') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let os_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OpenStackCloud" (version, "projectId", name, slug, "isAiInvestigationEnabled", "aiRemediationMode")
           VALUES (1, $1, 'os1', 'os1', TRUE, 'Ask') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let vmw_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "VMwareVCenter" (version, "projectId", name, slug, "isAiInvestigationEnabled", "aiRemediationMode")
           VALUES (1, $1, 'vmw1', 'vmw1', TRUE, 'Ask') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let xcp_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "XcpNgPool" (version, "projectId", name, slug, "poolIdentifier", "isAiInvestigationEnabled", "aiRemediationMode")
           VALUES (1, $1, 'xcp1', 'xcp1', 'pool-uuid-1', TRUE, 'Ask') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let ceph_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CephCluster" (version, "projectId", name, slug, "isAiInvestigationEnabled", "aiRemediationMode")
           VALUES (1, $1, 'ceph1', 'ceph1', TRUE, 'Ask') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let san_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "StorageArray" (version, "projectId", name, slug)
           VALUES (1, $1, 'san1', 'san1') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let fn_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ServerlessFunction" (version, "projectId", name, slug, "functionIdentifier")
           VALUES (1, $1, 'fn1', 'fn1', 'checkout-fn') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let iot_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IoTFleet" (version, "projectId", name, slug)
           VALUES (1, $1, 'fleet1', 'fleet1') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let net_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "NetworkDevice" (version, "projectId", name, slug, hostname, "nextPollAt")
           VALUES (1, $1, 'sw-core', 'sw-core', 'sw-core.local', NOW()) RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let db_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DatabaseServer" (version, "projectId", name, slug, "databaseIdentifier", "dbSystem", "memberEntityKeys", "isAiInvestigationEnabled", "aiRemediationMode")
           VALUES (1, $1, 'pg-main', 'pg-main', 'pg-main.internal:5432', 'postgresql', '["ek-extra-1"]'::jsonb, TRUE, 'Ask') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DatabaseServerEndpoint" (version, "projectId", "databaseServerId", endpoint, "isPrimary")
           VALUES (1, $1, $2, 'pg-replica.internal:5432', FALSE)"#,
    )
    .bind(project_id)
    .bind(db_id)
    .execute(&pool)
    .await?;

    // CloudResource variants: discovered Azure Service Bus, CloudEnvironment with platform,
    // CloudEnvironment without platform (refused), discovered resource without attrs (refused).
    let cloud_az_sb: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CloudResource" (version, "projectId", name, slug, "resourceIdentifier", "cloudResourceKind", "telemetryAttributes")
           VALUES (1, $1, 'sb-prod', 'sb-prod', '/subscriptions/1/resourceGroups/shop/providers/Microsoft.ServiceBus/namespaces/sb-prod', 'resource',
                   '{"azuremonitor.resource_id":"/subscriptions/1/resourceGroups/shop/providers/Microsoft.ServiceBus/namespaces/sb-prod"}'::jsonb) RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let cloud_env: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CloudResource" (version, "projectId", name, slug, "resourceIdentifier", "cloudResourceKind", "cloudPlatform", "cloudAccountId", "cloudRegion")
           VALUES (1, $1, 'aws-env', 'aws-env', 'aws:111:us-east-1', 'environment', 'aws_ec2', '111222333444', 'us-east-1') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let cloud_env_no_plat: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CloudResource" (version, "projectId", name, slug, "resourceIdentifier", "cloudResourceKind")
           VALUES (1, $1, 'bad-env', 'bad-env', 'env-bad', 'environment') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let cloud_disc_no_attrs: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CloudResource" (version, "projectId", name, slug, "resourceIdentifier", "cloudResourceKind")
           VALUES (1, $1, 'no-attr', 'no-attr', 'res-no-attr', 'resource') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;

    // Seed 12 grouped metric series on Host to exercise MAX_SERIES=10 truncation + host auto-split + logs + traces!
    let now = Utc::now();
    let host_key = key_for_host(&pstr, "h1.prod");
    let mut metric_rows = Vec::new();
    for i in 0..12u32 {
        metric_rows.push(base_ch_row(
            project_id,
            host_id,
            json!({
                "time": ch_ts(now - ChronoDuration::minutes(5)),
                "timeUnixNano": (now - ChronoDuration::minutes(5)).timestamp_nanos_opt().unwrap_or(0),
                "name": "system.disk.io",
                "metricPointType": "Sum",
                "value": f64::from((i + 1) * 10),
                "entityKey": host_key,
                "attributes": { "device": format!("nvme{i}n1"), "resource.host.name": "h1.prod" }
            }),
        ));
    }
    // Add an Azure Service Bus metric row so Sum default path runs
    metric_rows.push(base_ch_row(
        project_id,
        cloud_az_sb,
        json!({
            "time": ch_ts(now - ChronoDuration::minutes(4)),
            "timeUnixNano": (now - ChronoDuration::minutes(4)).timestamp_nanos_opt().unwrap_or(0),
            "name": "azure_incomingmessages_total",
            "metricPointType": "Gauge",
            "value": 55.0,
            "attributes": { "azuremonitor.resource_id": "/subscriptions/1/resourceGroups/shop/providers/Microsoft.ServiceBus/namespaces/sb-prod" }
        }),
    ));
    // Add a DatabaseServer metric row via entityKey
    let mut db_attrs = BTreeMap::new();
    db_attrs.insert("oneuptime.database.server.id", db_id.to_string());
    let db_key = compute_entity_key(
        &pstr,
        "database.server",
        &db_attrs.iter().map(|(k, v)| (*k, v.as_str())).collect(),
    );
    metric_rows.push(base_ch_row(
        project_id,
        db_id,
        json!({
            "time": ch_ts(now - ChronoDuration::minutes(3)),
            "timeUnixNano": (now - ChronoDuration::minutes(3)).timestamp_nanos_opt().unwrap_or(0),
            "name": "db.client.connections.usage",
            "metricPointType": "Gauge",
            "value": 12.0,
            "entityKey": db_key,
        }),
    ));
    ch.insert_json_each_row_bytes("MetricItemV3", ndjson(&metric_rows).as_bytes())
        .await?;

    let net_log = base_ch_row(
        project_id,
        net_id,
        json!({
            "time": ch_ts(now - ChronoDuration::minutes(3)),
            "timeUnixNano": (now - ChronoDuration::minutes(3)).timestamp_nanos_opt().unwrap_or(0),
            "severityText": "WARN",
            "severityNumber": 13,
            "body": "link flap eth0",
            "attributes": { "networkDevice.id": net_id.to_string() }
        }),
    );
    ch.insert_json_each_row_bytes("LogItemV3", ndjson(&[net_log]).as_bytes())
        .await?;

    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let exec = PgClickHouseToolExecutor::new(
        pool.clone(),
        Some(Arc::clone(&ch_client)),
        caller(project_id, Some(user_id), false),
    );
    let viewer_exec = exec
        .clone()
        .with_viewer_resource_access(Arc::clone(&pg_service), owner_props(project_id, user_id));

    // Exercise ALL 16 RESOURCE_KINDS!
    let all_16: &[(&str, Uuid)] = &[
        ("Host", host_id),
        ("DockerHost", docker_id),
        ("PodmanHost", podman_id),
        ("KubernetesCluster", k8s_id),
        ("DockerSwarmCluster", swarm_id),
        ("ProxmoxCluster", pve_id),
        ("OpenStackCloud", os_id),
        ("VMwareVCenter", vmw_id),
        ("XcpNgPool", xcp_id),
        ("CephCluster", ceph_id),
        ("StorageArray", san_id),
        ("ServerlessFunction", fn_id),
        ("CloudResource", cloud_az_sb),
        ("IoTFleet", iot_id),
        ("NetworkDevice", net_id),
        ("DatabaseServer", db_id),
    ];
    for &(kind, rid) in all_16 {
        let out = exec
            .execute_observability_tool(
                &pstr,
                "query_resource_telemetry",
                &args(json!({
                    "resourceType": kind,
                    "resourceId": rid.to_string(),
                    "signal": "metrics",
                })),
            )
            .await
            .map_err(|e| format!("metrics discover failed for {kind}: {e}"))?;
        assert!(out.success, "{kind} metrics discover failed");
    }

    // Viewer-scoped lookups across Named (DockerHost), Cloud (CloudEnvironment + Azure SB), Database, Device (Logs + Traces)
    for (kind, rid, sig) in [
        ("DockerHost", docker_id, "traces"),
        ("DockerHost", docker_id, "logs"),
        ("PodmanHost", podman_id, "metrics"),
        ("CloudResource", cloud_env, "metrics"),
        ("CloudResource", cloud_az_sb, "metrics"),
        ("DatabaseServer", db_id, "metrics"),
        ("NetworkDevice", net_id, "logs"),
        ("NetworkDevice", net_id, "traces"),
    ] {
        let out = viewer_exec
            .execute_observability_tool(
                &pstr,
                "query_resource_telemetry",
                &args(json!({
                    "resourceType": kind,
                    "resourceId": rid.to_string(),
                    "signal": sig,
                })),
            )
            .await
            .map_err(|e| format!("viewer {kind}/{sig} failed: {e}"))?;
        assert!(out.success);
    }

    // Grouped trend truncation (>10 series) + bool/number attribute filter + Azure Service Bus Sum default
    let grouped = exec
        .execute_observability_tool(
            &pstr,
            "query_resource_telemetry",
            &args(json!({
                "resourceType": "Host",
                "resourceId": host_id.to_string(),
                "signal": "metrics",
                "metricName": "system.disk.io",
                "mode": "trend",
                "groupBy": ["device"],
            })),
        )
        .await?;
    assert!(grouped.success);
    // Ten of the twelve, the highest first, and the model is told that there are more.
    let series = grouped.text.matches("series=device=nvme").count();
    assert_eq!(series, 10, "{}", grouped.text);
    assert!(
        grouped.text.contains("device=nvme11n1") && !grouped.text.contains("device=nvme0n1"),
        "{}",
        grouped.text
    );

    let attr_typed = exec
        .execute_observability_tool(
            &pstr,
            "query_resource_telemetry",
            &args(json!({
                "resourceType": "Host",
                "resourceId": host_id.to_string(),
                "signal": "metrics",
                "metricName": "system.disk.io",
                "mode": "summary",
                "attributes": { "flag": true, "rank": 1 },
            })),
        )
        .await?;
    assert!(attr_typed.success);

    let az_sum = exec
        .execute_observability_tool(
            &pstr,
            "query_resource_telemetry",
            &args(json!({
                "resourceType": "CloudResource",
                "resourceId": cloud_az_sb.to_string(),
                "signal": "metrics",
                "metricName": "azure_incomingmessages_total",
                "mode": "summary",
            })),
        )
        .await?;
    assert!(
        az_sum.text.contains("value=55 | observationCount=1") && az_sum.text.contains("Metric Sum"),
        "{}",
        az_sum.text
    );

    // CloudEnvironment with cloudPlatform/account/region + 30-day trend (Interval::Day calendar_note)
    let env_trend = exec
        .execute_observability_tool(
            &pstr,
            "query_resource_telemetry",
            &args(json!({
                "resourceType": "CloudResource",
                "resourceId": cloud_env.to_string(),
                "signal": "metrics",
                "metricName": "system.cpu.utilization",
                "mode": "trend",
                "aggregationType": "P95",
                "startTime": (now - ChronoDuration::days(30)).to_rfc3339(),
            })),
        )
        .await?;
    assert!(
        env_trend.text.contains("Metric P95; trend.")
            && env_trend.text.contains("Each 1-day bucket is a UTC day"),
        "{}",
        env_trend.text
    );

    // What cannot be read is refused with what to send in its place.
    let long_key = "k".repeat(260);
    let long_val = "v".repeat(1030);
    let mut too_many = Map::new();
    for i in 0..11 {
        too_many.insert(format!("k{i}"), json!("v"));
    }
    let host = host_id.to_string();
    let of_the_host = |more: Value| {
        let mut asked = args(json!({
            "resourceType": "Host",
            "resourceId": host,
            "signal": "metrics",
        }));
        asked.extend(args(more));
        asked
    };
    for (bad, wanted) in [
        (
            json!({ "resourceType": "BogusKind" }),
            "resourceType must be one of Host, DockerHost, PodmanHost,",
        ),
        (
            json!({ "resourceId": "not-a-uuid" }),
            "resourceId must be a valid OneUptime UUID.",
        ),
        (
            json!({ "resourceId": Uuid::new_v4().to_string() }),
            "Resource not found or you do not have access to it.",
        ),
        (
            json!({ "resourceType": "CloudResource", "resourceId": cloud_env_no_plat.to_string() }),
            "This cloud environment has no cloud platform identity yet;",
        ),
        (
            json!({ "resourceType": "CloudResource", "resourceId": cloud_disc_no_attrs.to_string() }),
            "This cloud resource has no recorded metric attributes yet;",
        ),
        (
            json!({ "signal": "bogus" }),
            "signal must be metrics, logs or traces.",
        ),
        (json!({ "mode": "bogus" }), "mode must be trend or summary."),
        (
            json!({ "aggregationType": "bogus" }),
            "Invalid aggregationType.",
        ),
        (
            json!({ "attributes": "not-object" }),
            "attributes must be an object of attribute keys and values",
        ),
        (
            json!({ "attributes": { long_key: "x" } }),
            "is longer than 256 characters.",
        ),
        (
            json!({ "attributes": { "k": [1, 2] } }),
            "The value of attribute \"k\" must be a string, a number or a boolean.",
        ),
        (
            json!({ "attributes": { "k": long_val } }),
            "The value of attribute \"k\" is longer than 1024 characters.",
        ),
        (
            json!({ "attributes": Value::Object(too_many) }),
            "At most 10 attribute filters are supported; 11 were given.",
        ),
        (
            json!({ "groupBy": ["a", "b", "c", "d"] }),
            "groupBy takes at most 3 attribute keys; 4 were given.",
        ),
        (
            json!({ "groupBy": ["device"] }),
            "groupBy needs a metricName.",
        ),
    ] {
        let error = exec
            .execute_observability_tool(&pstr, "query_resource_telemetry", &of_the_host(bad))
            .await
            .err()
            .ok_or_else(|| format!("expected: {wanted}"))?;
        assert!(error.contains(wanted), "{error}");
    }

    Ok(())
}
