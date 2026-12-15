//! Live PostgreSQL integration tests exercising production domain executors
//! across on-call, incidents/alerts/episodes/SLA/postmortem, status pages,
//! monitors/probes/SLO, telemetry/RUM/LLM, AI/auto-remediation/health/workflow/
//! runbook/runner/certificates/hard-delete, owner notifications, and security /
//! infrastructure sweeps.

use crate::fixtures::{deps, run_job, TestResult};
use chrono::{Duration as ChronoDuration, Utc};
use ou_config::EnvSource;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::execution::{JobDeadline, NoopBootMigrationHooks};
use ou_workers::owner_dispatch::{
    OwnerNotificationDispatcher, OwnerNotificationKind, PgOwnerProbeRunner,
    OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME,
};
use ou_workers::queues::QueueName;
use ou_workers::{
    InMemoryQueueBackend, JobProcessOutcome, NamedJobRequest, WorkerConfig, WorkerQueueBackend,
    WorkerRuntime,
};
use serde_json::json;
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

async fn create_project(pool: &PgPool, name: &str) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, $1, $2) RETURNING _id"#,
    )
    .bind(name)
    .bind(format!("proj-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
}

async fn create_user(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    let suffix = Uuid::new_v4().simple().to_string();
    sqlx::query_scalar(
        r#"INSERT INTO "User" (version, email, slug) VALUES (1, $1, $2) RETURNING _id"#,
    )
    .bind(format!("user-{suffix}@example.com"))
    .bind(format!("user-{suffix}"))
    .fetch_one(pool)
    .await
}

async fn create_incident_state(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    order: i16,
    is_created: bool,
    is_resolved: bool,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "IncidentState"
           (version, "projectId", name, slug, color, "order",
            "isCreatedState", "isAcknowledgedState", "isResolvedState")
           VALUES (1, $1, $2, $3, '#000000', $4, $5, FALSE, $6) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(name)
    .bind(format!("inc-state-{}", Uuid::new_v4().simple()))
    .bind(order)
    .bind(is_created)
    .bind(is_resolved)
    .fetch_one(pool)
    .await
}

async fn create_incident_severity(pool: &PgPool, project_id: Uuid) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "IncidentSeverity"
           (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Critical', $2, '#ff0000', 1) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(format!("inc-sev-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
}

async fn create_alert_state(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    order: i16,
    is_created: bool,
    is_resolved: bool,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "AlertState"
           (version, "projectId", name, color, "order",
            "isCreatedState", "isAcknowledgedState", "isResolvedState")
           VALUES (1, $1, $2, '#000000', $3, $4, FALSE, $5) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(name)
    .bind(order)
    .bind(is_created)
    .bind(is_resolved)
    .fetch_one(pool)
    .await
}

async fn create_alert_severity(pool: &PgPool, project_id: Uuid) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "AlertSeverity"
           (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'High', $2, '#ff0000', 1) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(format!("al-sev-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
}

async fn create_monitor_status(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    priority: i32,
    is_operational: bool,
    is_offline: bool,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus"
           (version, "projectId", name, slug, color, priority,
            "isOperationalState", "isOfflineState")
           VALUES (1, $1, $2, $3, '#00ff00', $4, $5, $6) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(name)
    .bind(format!("mon-status-{}", Uuid::new_v4().simple()))
    .bind(priority)
    .bind(is_operational)
    .bind(is_offline)
    .fetch_one(pool)
    .await
}

/// On-call executors: pending policy execution, ack-timeout re-page, AI hold release,
/// stuck user timeline settlement, and old time-log cleanup.
#[tokio::test]
async fn on_call_executors_advance_and_settle_postgres_state() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());

    let project_id = create_project(&pool, "OnCallTest").await?;
    let user_id = create_user(&pool).await?;
    let now = Utc::now();

    let policy_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OnCallDutyPolicy"
           (version, "projectId", name, slug, "acknowledgementTimeoutInMinutes")
           VALUES (1, $1, 'Primary', $2, 10) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(format!("pol-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;

    let rule_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule"
           (version, "projectId", "onCallDutyPolicyId", name, "order", "escalateAfterInMinutes")
           VALUES (1, $1, $2, 'Level 1', 1, 5) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(policy_id)
    .fetch_one(&pool)
    .await?;

    // 1. Pending policy execution log -> advances to rule 1
    let exec_pending_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
           (version, "projectId", "onCallDutyPolicyId", status, "statusMessage", "userNotificationEventType")
           VALUES (1, $1, $2, 'Scheduled', 'Waiting', 'IncidentCreated') RETURNING _id"#,
    )
    .bind(project_id)
    .bind(policy_id)
    .fetch_one(&pool)
    .await?;

    // 2. Acknowledged log whose ack timeout elapsed -> re-paged (Executing, pageAgainNumber = 1)
    let exec_repaged_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
           (version, "projectId", "onCallDutyPolicyId", status, "statusMessage",
            "userNotificationEventType", "acknowledgementTimeoutStartedAt")
           VALUES (1, $1, $2, 'Acknowledged', 'Acked', 'IncidentCreated', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(policy_id)
    .bind(now - ChronoDuration::minutes(20))
    .fetch_one(&pool)
    .await?;

    // 3. AI first-responder hold whose pagingStartsAt elapsed -> Executing, aiHoldOutcome='Hold time ran out'
    let exec_hold_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
           (version, "projectId", "onCallDutyPolicyId", status, "aiHoldOutcome", "statusMessage",
            "userNotificationEventType", "pagingStartsAt")
           VALUES (1, $1, $2, 'Waiting', 'Holding', 'Held for AI', 'IncidentCreated', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(policy_id)
    .bind(now - ChronoDuration::minutes(2))
    .fetch_one(&pool)
    .await?;

    // 4. Old OnCallDutyPolicyTimeLog (>365 days) -> deleted
    let old_time_log_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OnCallDutyPolicyTimeLog"
           (version, "projectId", "userId", "startsAt", "endsAt")
           VALUES (1, $1, $2, $3, $4) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(now - ChronoDuration::days(400))
    .bind(now - ChronoDuration::days(399))
    .fetch_one(&pool)
    .await?;

    // 5. Stuck UserOnCallLogTimeline (>15 minutes) -> settled to Error
    let exec_tl_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline"
           (version, "projectId", "onCallDutyPolicyExecutionLogId", status, "statusMessage", "userNotificationEventType")
           VALUES (1, $1, $2, 'Executing', 'Sending', 'IncidentCreated') RETURNING _id"#,
    )
    .bind(project_id)
    .bind(exec_pending_id)
    .fetch_one(&pool)
    .await?;
    let user_log_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "UserOnCallLog"
           (version, "projectId", "userId", "onCallDutyPolicyExecutionLogId",
            "onCallDutyPolicyExecutionLogTimelineId", status, "statusMessage", "userNotificationEventType")
           VALUES (1, $1, $2, $3, $4, 'Executing', 'In flight', 'IncidentCreated') RETURNING _id"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(exec_pending_id)
    .bind(exec_tl_id)
    .fetch_one(&pool)
    .await?;
    let user_tl_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "UserOnCallLogTimeline"
           (version, "projectId", "userId", "userNotificationLogId",
            "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
            status, "statusMessage", "userNotificationEventType", "createdAt")
           VALUES (1, $1, $2, $3, $4, $5, 'Sending', 'Stuck', 'IncidentCreated', $6) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(user_log_id)
    .bind(exec_pending_id)
    .bind(exec_tl_id)
    .bind(now - ChronoDuration::minutes(30))
    .fetch_one(&pool)
    .await?;

    // Run holds first so exec_hold_id transitions cleanly, then page-again, then execute-pending
    assert_eq!(
        run_job(
            &deps,
            "OnCallDutyPolicyExecutionLog:ReviewAiFirstResponderHolds",
            JobDeadline::none()
        )
        .await?
        .records_processed,
        1
    );
    assert_eq!(
        run_job(
            &deps,
            "OnCallDutyPolicyExecutionLog:PageAgainAfterAcknowledgementTimeout",
            JobDeadline::none()
        )
        .await?
        .records_processed,
        1
    );
    assert!(
        run_job(
            &deps,
            "OnCallDutyPolicyExecutionLog:ExecutePendingExecutions",
            JobDeadline::none()
        )
        .await?
        .records_processed
            >= 1
    );
    assert_eq!(
        run_job(
            &deps,
            "UserOnCallLog:ExecutePendingExecutions",
            JobDeadline::none()
        )
        .await?
        .records_processed,
        1
    );
    assert_eq!(
        run_job(
            &deps,
            "UserOnCallLogTimeline:SettleStuckNotifications",
            JobDeadline::none()
        )
        .await?
        .records_processed,
        1
    );
    assert_eq!(
        run_job(&deps, "OnCallDuty:DeleteOldTimeLogs", JobDeadline::none())
            .await?
            .records_processed,
        1
    );

    let last_rule: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "lastExecutedEscalationRuleId" FROM "OnCallDutyPolicyExecutionLog" WHERE _id = $1"#,
    )
    .bind(exec_pending_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(last_rule, Some(rule_id));

    let page_again: Option<i32> = sqlx::query_scalar(
        r#"SELECT "pageAgainNumber" FROM "OnCallDutyPolicyExecutionLog" WHERE _id = $1"#,
    )
    .bind(exec_repaged_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(page_again, Some(1));

    let hold_outcome: Option<String> = sqlx::query_scalar(
        r#"SELECT "aiHoldOutcome" FROM "OnCallDutyPolicyExecutionLog" WHERE _id = $1"#,
    )
    .bind(exec_hold_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(hold_outcome.as_deref(), Some("Hold time ran out"));

    let tl_status: String =
        sqlx::query_scalar(r#"SELECT status FROM "UserOnCallLogTimeline" WHERE _id = $1"#)
            .bind(user_tl_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(tl_status, "Error");

    let time_log_exists: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(SELECT 1 FROM "OnCallDutyPolicyTimeLog" WHERE _id = $1)"#,
    )
    .bind(old_time_log_id)
    .fetch_one(&pool)
    .await?;
    assert!(!time_log_exists);

    Ok(())
}

/// Incidents, alerts, episodes, SLA breaches, postmortem settlement, and subscriber
/// notification timeout executors against live PostgreSQL.
#[tokio::test]
async fn incidents_episodes_sla_postmortem_and_subscriber_timeout_work_on_postgres() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());

    let project_id = create_project(&pool, "IncidentsTest").await?;
    sqlx::query(
        r#"UPDATE "Project" SET "incidentRetentionInDays" = 7, "alertRetentionInDays" = 7 WHERE _id = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    let inc_created = create_incident_state(&pool, project_id, "Created", 1, true, false).await?;
    let inc_resolved = create_incident_state(&pool, project_id, "Resolved", 2, false, true).await?;
    let inc_sev = create_incident_severity(&pool, project_id).await?;
    let al_created = create_alert_state(&pool, project_id, "Created", 1, true, false).await?;
    let al_resolved = create_alert_state(&pool, project_id, "Resolved", 2, false, true).await?;
    let al_sev = create_alert_severity(&pool, project_id).await?;
    let now = Utc::now();

    // 1. Old resolved incident -> soft-deleted by Incident:DeleteResolvedIncidents
    let old_inc_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Incident"
           (version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", "updatedAt")
           VALUES (1, $1, 'Old Resolved', $2, $3, $4, $5) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(format!("inc-{}", Uuid::new_v4().simple()))
    .bind(inc_resolved)
    .bind(inc_sev)
    .bind(now - ChronoDuration::days(14))
    .fetch_one(&pool)
    .await?;

    // 2. Open incident with stuck InProgress subscriber notification (with pages notified) + breached SLA
    let open_inc_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Incident"
           (version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId",
            "subscriberNotificationStatusOnIncidentCreated",
            "subscriberNotificationClaimedAtOnIncidentCreated",
            "statusPagesNotifiedOnCreation")
           VALUES (1, $1, 'Active Outage', $2, $3, $4, 'InProgress', $5, '["page-1"]'::jsonb) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(format!("inc-{}", Uuid::new_v4().simple()))
    .bind(inc_created)
    .bind(inc_sev)
    .bind(now - ChronoDuration::minutes(50))
    .fetch_one(&pool)
    .await?;

    let sla_rule_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentSlaRule"
           (version, "projectId", name, "order", "isEnabled", "responseTimeInMinutes", "resolutionTimeInMinutes")
           VALUES (1, $1, 'P1 SLA', 1, TRUE, 15, 60) RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;

    let sla_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentSla"
           (version, "projectId", "incidentId", "incidentSlaRuleId",
            "responseDeadline", "resolutionDeadline", status, "slaStartedAt")
           VALUES (1, $1, $2, $3, $4, $5, 'On Track', $6) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(open_inc_id)
    .bind(sla_rule_id)
    .bind(now - ChronoDuration::minutes(5))
    .bind(now + ChronoDuration::minutes(30))
    .bind(now - ChronoDuration::minutes(20))
    .fetch_one(&pool)
    .await?;

    // 3. Old resolved alert + open AlertEpisode ready for auto-resolve
    let old_alert_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Alert"
           (version, "projectId", title, "currentAlertStateId", "alertSeverityId", "updatedAt")
           VALUES (1, $1, 'Old Alert', $2, $3, $4) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(al_resolved)
    .bind(al_sev)
    .bind(now - ChronoDuration::days(14))
    .fetch_one(&pool)
    .await?;

    let alert_ep_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AlertEpisode"
           (version, "projectId", title, "currentAlertStateId", "alertSeverityId", "allAlertsResolvedAt")
           VALUES (1, $1, 'Episode 1', $2, $3, $4) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(al_created)
    .bind(al_sev)
    .bind(now - ChronoDuration::minutes(5))
    .fetch_one(&pool)
    .await?;

    // 4. PostmortemDocument pending settle
    let pm_doc_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentPostmortemDocument"
           (version, "projectId", "incidentId", state, "isWriteBackPending", "lastEditedAt")
           VALUES (1, $1, $2, 'doc-state', TRUE, $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(open_inc_id)
    .bind(now - ChronoDuration::minutes(5))
    .fetch_one(&pool)
    .await?;

    assert_eq!(
        run_job(
            &deps,
            "Incident:DeleteResolvedIncidents",
            JobDeadline::none()
        )
        .await?
        .records_processed,
        1
    );
    assert_eq!(
        run_job(&deps, "Alert:DeleteResolvedAlerts", JobDeadline::none())
            .await?
            .records_processed,
        1
    );
    assert_eq!(
        run_job(&deps, "AlertEpisode:AutoResolve", JobDeadline::none())
            .await?
            .records_processed,
        1
    );
    assert_eq!(
        run_job(&deps, "IncidentSla:CheckSlaBreaches", JobDeadline::none())
            .await?
            .records_processed,
        1
    );
    assert_eq!(
        run_job(&deps, "PostmortemDocument:Settle", JobDeadline::none())
            .await?
            .records_processed,
        1
    );
    assert_eq!(
        run_job(
            &deps,
            "StatusPageSubscriber:TimeoutStuckNotifications",
            JobDeadline::none()
        )
        .await?
        .records_processed,
        1
    );

    let inc_deleted: bool =
        sqlx::query_scalar(r#"SELECT "deletedAt" IS NOT NULL FROM "Incident" WHERE _id = $1"#)
            .bind(old_inc_id)
            .fetch_one(&pool)
            .await?;
    assert!(inc_deleted);

    let al_deleted: bool =
        sqlx::query_scalar(r#"SELECT "deletedAt" IS NOT NULL FROM "Alert" WHERE _id = $1"#)
            .bind(old_alert_id)
            .fetch_one(&pool)
            .await?;
    assert!(al_deleted);

    let ep_state: Uuid =
        sqlx::query_scalar(r#"SELECT "currentAlertStateId" FROM "AlertEpisode" WHERE _id = $1"#)
            .bind(alert_ep_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(ep_state, al_resolved);

    let sla_status: String =
        sqlx::query_scalar(r#"SELECT status FROM "IncidentSla" WHERE _id = $1"#)
            .bind(sla_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(sla_status, "Response Breached");

    let pm_pending: bool = sqlx::query_scalar(
        r#"SELECT "isWriteBackPending" FROM "IncidentPostmortemDocument" WHERE _id = $1"#,
    )
    .bind(pm_doc_id)
    .fetch_one(&pool)
    .await?;
    assert!(!pm_pending);

    let sub_row = sqlx::query(
        r#"SELECT "subscriberNotificationStatusOnIncidentCreated" AS st,
                  "subscriberNotificationStatusMessage" AS msg,
                  version
           FROM "Incident" WHERE _id = $1"#,
    )
    .bind(open_inc_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(sub_row.try_get::<String, _>("st")?, "Failed");
    assert!(sub_row
        .try_get::<String, _>("msg")?
        .contains("remaining status pages"));
    assert_eq!(sub_row.try_get::<i32, _>("version")?, 2);

    Ok(())
}

/// Monitors, probes, telemetry entities, AI runs, instance capacity, workflows,
/// runbooks, hard deletes, and security sweeps against live PostgreSQL.
#[tokio::test]
async fn monitors_telemetry_ai_health_and_security_executors_work_on_postgres() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());

    let project_id = create_project(&pool, "OpsTest").await?;
    let op_status = create_monitor_status(&pool, project_id, "Operational", 1, true, false).await?;
    let off_status = create_monitor_status(&pool, project_id, "Offline", 2, false, true).await?;
    let now = Utc::now();

    // 1. Monitor with mismatched currentMonitorStatusId + raw secret key needing at-rest hash
    let monitor_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Monitor"
           (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId",
            "incomingRequestSecretKey")
           VALUES (1, $1, 'API', $2, 'Website', $3, 'secret-monitor-key') RETURNING _id"#,
    )
    .bind(project_id)
    .bind(format!("mon-{}", Uuid::new_v4().simple()))
    .bind(op_status)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatusTimeline"
           (version, "projectId", "monitorId", "monitorStatusId", "startsAt")
           VALUES (1, $1, $2, $3, $4)"#,
    )
    .bind(project_id)
    .bind(monitor_id)
    .bind(off_status)
    .bind(now)
    .execute(&pool)
    .await?;

    // 2. Stale connected Probe -> Disconnected
    let probe_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Probe"
           (version, "projectId", key, name, slug, "probeVersion", "connectionStatus", "lastAlive")
           VALUES (1, $1, 'k', 'US-East', $2, '18.7.0', 'Connected', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(format!("probe-{}", Uuid::new_v4().simple()))
    .bind(now - ChronoDuration::minutes(15))
    .fetch_one(&pool)
    .await?;

    // 3. Stale Discovered InventoryItem (KubernetesPod >24h) vs Manual InventoryItem (must NOT be pruned!)
    let stale_pod_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "InventoryItem"
           (version, "projectId", "entityType", "entityKey", "displayName", source, "firstSeenAt", "lastSeenAt")
           VALUES (1, $1, 'KubernetesPod', 'k8s:pod:stale', 'stale-pod', 'Discovered', $2, $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now - ChronoDuration::hours(48))
    .fetch_one(&pool)
    .await?;
    let manual_item_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "InventoryItem"
           (version, "projectId", "entityType", "entityKey", "displayName", source, "firstSeenAt", "lastSeenAt")
           VALUES (1, $1, 'KubernetesPod', 'k8s:pod:manual', 'manual-pod', 'Manual', $2, $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now - ChronoDuration::hours(48))
    .fetch_one(&pool)
    .await?;

    // 4. Stuck Running AIRun (>12 min heartbeat) -> requeued
    let ai_run_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun"
           (version, "projectId", "runType", status, "attemptCount", "lastHeartbeatAt")
           VALUES (1, $1, 'Investigation', 'Running', 1, $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now - ChronoDuration::minutes(20))
    .fetch_one(&pool)
    .await?;

    // 5. Expired SecurityBlock + stuck SecurityPlaybookRun + AI-held SecurityCase
    let sec_block_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "SecurityBlock"
           (version, "projectId", "indicatorType", value, action, state, "expiresAt")
           VALUES (1, $1, 'IpAddress', '203.0.113.10', 'Block', 'Active', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now - ChronoDuration::minutes(5))
    .fetch_one(&pool)
    .await?;

    let sec_status_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "SecurityCaseStatus"
           (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Open', $2, '#ff0000', 1) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(format!("sec-st-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;

    let sec_priority_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "SecurityCasePriority"
           (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'High', $2, '#ff0000', 1) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(format!("sec-pr-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;

    let sec_case_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "SecurityCase"
           (version, "projectId", title, "securityCaseStatusId", "securityCasePriorityId",
            "aiHoldUntil", "acknowledgeDueAt")
           VALUES (1, $1, 'Suspicious login', $2, $3, $4, $4) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(sec_status_id)
    .bind(sec_priority_id)
    .bind(now - ChronoDuration::minutes(10))
    .fetch_one(&pool)
    .await?;

    let playbook_run_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "SecurityPlaybookRun"
           (version, "projectId", "securityCaseId", "playbookName", trigger, status, "startedAt")
           VALUES (1, $1, $2, 'IsolateHost', 'Manual', 'Running', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(sec_case_id)
    .bind(now - ChronoDuration::minutes(60))
    .fetch_one(&pool)
    .await?;

    assert_eq!(
        run_job(
            &deps,
            "Monitor:KeepCurrentStateConsistent",
            JobDeadline::none()
        )
        .await?
        .records_processed,
        1
    );
    assert_eq!(
        run_job(&deps, "PresentedKeys:ProtectAtRest", JobDeadline::none())
            .await?
            .records_processed,
        1
    );
    assert_eq!(
        run_job(&deps, "Probe:UpdateConnectionStatus", JobDeadline::none())
            .await?
            .records_processed,
        1
    );
    assert_eq!(
        run_job(
            &deps,
            "TelemetryEntity:PruneStaleEntities",
            JobDeadline::none()
        )
        .await?
        .records_processed,
        1
    );
    assert_eq!(
        run_job(&deps, "AIChat:TimeoutStuckRuns", JobDeadline::none())
            .await?
            .records_processed,
        1
    );
    assert_eq!(
        run_job(
            &deps,
            "InstanceHealth:EvaluateInstanceCapacity",
            JobDeadline::none()
        )
        .await?
        .records_processed,
        6
    );
    assert_eq!(
        run_job(&deps, "InstanceHealth:RecordFindings", JobDeadline::none())
            .await?
            .records_processed,
        1
    );
    assert_eq!(
        run_job(
            &deps,
            "SecurityBlocklist:ExpireSecurityBlocks",
            JobDeadline::none()
        )
        .await?
        .records_processed,
        1
    );
    assert_eq!(
        run_job(&deps, "SecurityPlaybooks:RecoverRuns", JobDeadline::none())
            .await?
            .records_processed,
        1
    );
    assert_eq!(
        run_job(&deps, "SecurityCases:ReviewAiHolds", JobDeadline::none())
            .await?
            .records_processed,
        1
    );
    assert_eq!(
        run_job(
            &deps,
            "SecurityCases:CheckResponseTargets",
            JobDeadline::none()
        )
        .await?
        .records_processed,
        1
    );

    let mon_row = sqlx::query(
        r#"SELECT "currentMonitorStatusId", "incomingRequestSecretKeyHash" FROM "Monitor" WHERE _id = $1"#,
    )
    .bind(monitor_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        mon_row.try_get::<Uuid, _>("currentMonitorStatusId")?,
        off_status
    );
    assert!(mon_row
        .try_get::<Option<String>, _>("incomingRequestSecretKeyHash")?
        .is_some());

    let probe_status: String =
        sqlx::query_scalar(r#"SELECT "connectionStatus" FROM "Probe" WHERE _id = $1"#)
            .bind(probe_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(probe_status, "Disconnected");

    let stale_gone: bool =
        sqlx::query_scalar(r#"SELECT NOT EXISTS(SELECT 1 FROM "InventoryItem" WHERE _id = $1)"#)
            .bind(stale_pod_id)
            .fetch_one(&pool)
            .await?;
    let manual_kept: bool =
        sqlx::query_scalar(r#"SELECT EXISTS(SELECT 1 FROM "InventoryItem" WHERE _id = $1)"#)
            .bind(manual_item_id)
            .fetch_one(&pool)
            .await?;
    assert!(stale_gone);
    assert!(manual_kept);

    let ai_status: String = sqlx::query_scalar(r#"SELECT status FROM "AIRun" WHERE _id = $1"#)
        .bind(ai_run_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(ai_status, "Queued");

    let block_state: String =
        sqlx::query_scalar(r#"SELECT state FROM "SecurityBlock" WHERE _id = $1"#)
            .bind(sec_block_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(block_state, "Expired");

    let pb_status: String =
        sqlx::query_scalar(r#"SELECT status FROM "SecurityPlaybookRun" WHERE _id = $1"#)
            .bind(playbook_run_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(pb_status, "Failed");

    let case_row = sqlx::query(
        r#"SELECT "aiHoldOutcome", "acknowledgeMissedAt" FROM "SecurityCase" WHERE _id = $1"#,
    )
    .bind(sec_case_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        case_row
            .try_get::<Option<String>, _>("aiHoldOutcome")?
            .as_deref(),
        Some("TimedOut")
    );
    assert!(case_row
        .try_get::<Option<chrono::DateTime<Utc>>, _>("acknowledgeMissedAt")?
        .is_some());

    Ok(())
}

/// End-to-end `OwnerNotifications:Dispatch` (real `PgOwnerProbeRunner`) ->
/// enqueues pending owner notification jobs -> `OwnerNotificationsExecutor`
/// settles both `OwnerNotificationDelivery` and unnotified `*OwnerUser` rows!
#[tokio::test]
async fn owner_notifications_dispatch_and_executor_settle_postgres_rows() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, cache) = deps(&pool, Vec::new());

    let project_id = create_project(&pool, "OwnerNotifTest").await?;
    let user_id = create_user(&pool).await?;
    let op_status = create_monitor_status(&pool, project_id, "Operational", 1, true, false).await?;
    let monitor_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Monitor"
           (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId",
            "isOwnerNotifiedOfResourceCreation")
           VALUES (1, $1, 'Checkout', $2, 'Website', $3, TRUE) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(format!("mon-{}", Uuid::new_v4().simple()))
    .bind(op_status)
    .fetch_one(&pool)
    .await?;

    // Unnotified MonitorOwnerUser row
    let owner_row_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorOwnerUser"
           (version, "projectId", "userId", "monitorId", "isOwnerNotified")
           VALUES (1, $1, $2, $3, FALSE) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(monitor_id)
    .fetch_one(&pool)
    .await?;

    // Pending OwnerNotificationDelivery row left alone > 2 minutes
    let delivery_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OwnerNotificationDelivery"
           (version, "projectId", kind, "resourceId", "eventId", occurrence,
            "userId", "isProjectOwner", status, attempts, "attemptedAt", "feedStatus")
           VALUES (1, $1, $2, $3, $4, 1, $5, FALSE, 'Pending', 1, $6, 'Pending') RETURNING _id"#,
    )
    .bind(project_id)
    .bind(OwnerNotificationKind::MonitorOwnerAdded.as_str())
    .bind(monitor_id)
    .bind(owner_row_id)
    .bind(user_id)
    .bind(Utc::now() - ChronoDuration::minutes(5))
    .fetch_one(&pool)
    .await?;

    // Build WorkerRuntime with real PgOwnerProbeRunner + all_ported registry
    let env = EnvSource::from_pairs([("APP_VERSION", "18.7.0"), ("WORKER_QUEUES", "all")]);
    let queue_backend = Arc::new(InMemoryQueueBackend::new());
    let runtime = WorkerRuntime::new(
        WorkerConfig::from_env(&env),
        Arc::clone(&queue_backend) as Arc<dyn WorkerQueueBackend>,
        Arc::new(ou_workers::execution::InMemoryCronLeaseStore::new()),
        cache,
        Arc::new(ou_workers::execution::InMemoryProcessRegistry::new()),
        Arc::new(ou_workers::execution::InMemoryRunRecorder::new()),
        Arc::new(OwnerNotificationDispatcher::with_default_jobs(Arc::new(
            PgOwnerProbeRunner::new(pool.clone()),
        ))),
    );

    let init = runtime
        .init_catalog(DomainExecutorRegistry::all_ported(&deps))
        .await?;
    assert!(init.catalog.unported.is_empty());
    runtime
        .boot(true, true, &NoopBootMigrationHooks, &[])
        .await?;

    // Drain startup jobs queued during init_catalog
    while runtime.process_next_job(QueueName::Worker).await?.is_some() {}

    // Run OwnerNotifications:Dispatch -> discovers MonitorOwner:SendOwnerAddedEmail via live PG UNION ALL
    runtime
        .enqueue_named_job(NamedJobRequest::scheduled(
            QueueName::Worker,
            OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME,
        ))
        .await?;
    let disp = runtime.process_next_job(QueueName::Worker).await?;
    assert!(matches!(disp, Some(JobProcessOutcome::Scheduled { .. })));

    // Execute the dispatched owner job -> settles MonitorOwnerUser & OwnerNotificationDelivery!
    let mut ran_monitor_owner = false;
    while let Some(outcome) = runtime.process_next_job(QueueName::Worker).await? {
        if let JobProcessOutcome::Scheduled { job_name, .. } = outcome {
            if job_name == "MonitorOwner:SendOwnerAddedEmail" {
                ran_monitor_owner = true;
            }
        }
    }
    assert!(
        ran_monitor_owner,
        "MonitorOwner:SendOwnerAddedEmail was dispatched and executed"
    );

    let notified: bool =
        sqlx::query_scalar(r#"SELECT "isOwnerNotified" FROM "MonitorOwnerUser" WHERE _id = $1"#)
            .bind(owner_row_id)
            .fetch_one(&pool)
            .await?;
    assert!(notified);

    let delivery_row = sqlx::query(
        r#"SELECT status, "feedStatus", attempts FROM "OwnerNotificationDelivery" WHERE _id = $1"#,
    )
    .bind(delivery_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(delivery_row.try_get::<String, _>("status")?, "Sent");
    assert_eq!(
        delivery_row
            .try_get::<Option<String>, _>("feedStatus")?
            .as_deref(),
        Some("Sent")
    );
    assert_eq!(delivery_row.try_get::<i32, _>("attempts")?, 2);

    // Silence unused import warning for json!
    let _ = json!({});
    Ok(())
}
