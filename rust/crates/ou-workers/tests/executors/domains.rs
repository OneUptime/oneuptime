//! Live PostgreSQL integration tests exercising production domain executors
//! across on-call, incidents/alerts/episodes/SLA/postmortem, status pages,
//! monitors/probes/SLO, telemetry/RUM/LLM, AI/auto-remediation/health/workflow/
//! runbook/runner/certificates/hard-delete, owner notifications, and security /
//! infrastructure sweeps.

use crate::fixtures::{deps, run_job, TestResult};
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use chrono::{Duration as ChronoDuration, Utc};
use ou_config::EnvSource;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::consumers::probe_ingest_queues::{ProbeIngestQueueConsumer, ProbeIngestQueueKind};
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

/// On-call housekeeping executors owned by `ou-workers` (`OnCallDuty:DeleteOldTimeLogs`,
/// `OnCallDutySchedule:DeleteOldShiftReminderLogs`) and proof that replaced on-call
/// execution/paging jobs are refused with `NoRustExecutor` instead of silently marking
/// pending pages completed without sending (`#14397` Findings 4 & 7).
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

    // 1. Pending policy execution log + UserOnCallLog must NOT be silently marked done
    //    when only `ou-workers` is registered (without `ou-domain-incidents`).
    let exec_pending_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
           (version, "projectId", "onCallDutyPolicyId", status, "statusMessage", "userNotificationEventType")
           VALUES (1, $1, $2, 'Scheduled', 'Waiting', 'IncidentCreated') RETURNING _id"#,
    )
    .bind(project_id)
    .bind(policy_id)
    .fetch_one(&pool)
    .await?;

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

    let registry = DomainExecutorRegistry::all_ported(&deps);
    for replaced in ou_workers::executors::on_call::REPLACED_BY_DOMAIN_INCIDENTS {
        let spec = ou_workers::catalog::find_job_spec(replaced, false)
            .ok_or_else(|| format!("missing catalog spec for {replaced}"))?;
        assert!(
            !registry.runs(spec),
            "replaced job {replaced} must not run via ou-workers fallback (#14397 Finding 7)"
        );
    }
    let exec_status: String =
        sqlx::query_scalar(r#"SELECT status FROM "OnCallDutyPolicyExecutionLog" WHERE _id = $1"#)
            .bind(exec_pending_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(exec_status, "Scheduled");
    let user_log_status: String =
        sqlx::query_scalar(r#"SELECT status FROM "UserOnCallLog" WHERE _id = $1"#)
            .bind(user_log_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(user_log_status, "Executing");

    // 2. Time logs: old ended (>200d), recent ended (100d), and old still-open (`endsAt IS NULL`).
    let old_ended_time_log_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OnCallDutyPolicyTimeLog"
           (version, "projectId", "userId", "startsAt", "endsAt")
           VALUES (1, $1, $2, $3, $4) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(now - ChronoDuration::days(250))
    .bind(now - ChronoDuration::days(205))
    .fetch_one(&pool)
    .await?;
    let recent_ended_time_log_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OnCallDutyPolicyTimeLog"
           (version, "projectId", "userId", "startsAt", "endsAt")
           VALUES (1, $1, $2, $3, $4) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(now - ChronoDuration::days(110))
    .bind(now - ChronoDuration::days(100))
    .fetch_one(&pool)
    .await?;
    let open_old_time_log_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OnCallDutyPolicyTimeLog"
           (version, "projectId", "userId", "startsAt", "endsAt")
           VALUES (1, $1, $2, $3, NULL) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(now - ChronoDuration::days(400))
    .fetch_one(&pool)
    .await?;

    // Self-hosted (billing_enabled = false) retains ALL on-call time logs indefinitely (#14397).
    assert_eq!(
        run_job(&deps, "OnCallDuty:DeleteOldTimeLogs", JobDeadline::none())
            .await?
            .records_processed,
        0
    );
    let kept_on_self_hosted: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(SELECT 1 FROM "OnCallDutyPolicyTimeLog" WHERE _id = $1)"#,
    )
    .bind(old_ended_time_log_id)
    .fetch_one(&pool)
    .await?;
    assert!(kept_on_self_hosted);

    // Cloud (billing_enabled = true) prunes ONLY ended time logs > 200 days old,
    // sparing recent ended rows AND open rows (`endsAt IS NULL`).
    let cloud_deps = deps.clone().with_billing_enabled(true);
    assert_eq!(
        run_job(
            &cloud_deps,
            "OnCallDuty:DeleteOldTimeLogs",
            JobDeadline::none()
        )
        .await?
        .records_processed,
        1
    );
    let old_ended_exists: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(SELECT 1 FROM "OnCallDutyPolicyTimeLog" WHERE _id = $1)"#,
    )
    .bind(old_ended_time_log_id)
    .fetch_one(&pool)
    .await?;
    assert!(!old_ended_exists);
    let recent_ended_exists: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(SELECT 1 FROM "OnCallDutyPolicyTimeLog" WHERE _id = $1)"#,
    )
    .bind(recent_ended_time_log_id)
    .fetch_one(&pool)
    .await?;
    assert!(recent_ended_exists);
    let open_old_exists: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(SELECT 1 FROM "OnCallDutyPolicyTimeLog" WHERE _id = $1)"#,
    )
    .bind(open_old_time_log_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        open_old_exists,
        "open time log (endsAt IS NULL) must never be deleted"
    );

    // 3. Old UserOnCallShiftReminderLog (>30 days) with canonical `kind` values ('reminder', 'catch-up', 'reassigned').
    let schedule_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OnCallDutyPolicySchedule"
           (version, "projectId", name, slug)
           VALUES (1, $1, 'Primary Rotation', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(format!("sched-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let old_reminder_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "UserOnCallShiftReminderLog"
           (version, "projectId", "userId", "onCallDutyPolicyScheduleId", "shiftStartsAt",
            "minutesBeforeShift", "kind", "claimedAt", "sentAt", "createdAt")
           VALUES (1, $1, $2, $3, $4, 30, 'reminder', $4, $4, $4) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(schedule_id)
    .bind(now - ChronoDuration::days(45))
    .fetch_one(&pool)
    .await?;
    let fresh_reminder_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "UserOnCallShiftReminderLog"
           (version, "projectId", "userId", "onCallDutyPolicyScheduleId", "shiftStartsAt",
            "minutesBeforeShift", "kind", "claimedAt", "sentAt", "createdAt")
           VALUES (1, $1, $2, $3, $4, 30, 'catch-up', $4, $4, $4) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(schedule_id)
    .bind(now - ChronoDuration::days(5))
    .fetch_one(&pool)
    .await?;

    assert_eq!(
        run_job(
            &deps,
            "OnCallDutySchedule:DeleteOldShiftReminderLogs",
            JobDeadline::none()
        )
        .await?
        .records_processed,
        1
    );
    assert!(
        !sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "UserOnCallShiftReminderLog" WHERE _id = $1)"#
        )
        .bind(old_reminder_id)
        .fetch_one(&pool)
        .await?
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "UserOnCallShiftReminderLog" WHERE _id = $1)"#
        )
        .bind(fresh_reminder_id)
        .fetch_one(&pool)
        .await?
    );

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

    // 1. Old resolved incident -> hard-deleted by Incident:DeleteResolvedIncidents
    let old_inc_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Incident"
           (version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", "createdAt", "updatedAt")
           VALUES (1, $1, 'Old Resolved', $2, $3, $4, $5, $5) RETURNING _id"#,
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
           (version, "projectId", title, "currentAlertStateId", "alertSeverityId", "createdAt", "updatedAt")
           VALUES (1, $1, 'Old Alert', $2, $3, $4, $4) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(al_resolved)
    .bind(al_sev)
    .bind(now - ChronoDuration::days(14))
    .fetch_one(&pool)
    .await?;

    let resolved_member_alert_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Alert"
           (version, "projectId", title, "currentAlertStateId", "alertSeverityId", "updatedAt")
           VALUES (1, $1, 'Resolved Member Alert', $2, $3, $4) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(al_resolved)
    .bind(al_sev)
    .bind(now)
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

    sqlx::query(
        r#"INSERT INTO "AlertEpisodeMember"
           (version, "projectId", "alertEpisodeId", "alertId", "addedAt")
           VALUES (1, $1, $2, $3, $4)"#,
    )
    .bind(project_id)
    .bind(alert_ep_id)
    .bind(resolved_member_alert_id)
    .bind(now - ChronoDuration::minutes(10))
    .execute(&pool)
    .await?;

    // 4. PostmortemDocument pending settle (valid base64 Yjs v1 state)
    let pm_state_b64 = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        ou_realtime::postmortem::empty_note_document(),
    );
    let pm_doc_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentPostmortemDocument"
           (version, "projectId", "incidentId", state, "isWriteBackPending", "lastEditedAt")
           VALUES (1, $1, $2, $3, TRUE, $4) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(open_inc_id)
    .bind(&pm_state_b64)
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
        sqlx::query_scalar(r#"SELECT NOT EXISTS(SELECT 1 FROM "Incident" WHERE _id = $1)"#)
            .bind(old_inc_id)
            .fetch_one(&pool)
            .await?;
    assert!(inc_deleted);

    let al_deleted: bool =
        sqlx::query_scalar(r#"SELECT NOT EXISTS(SELECT 1 FROM "Alert" WHERE _id = $1)"#)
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
    let (base_deps, _cache) = deps(&pool, Vec::new());
    let deps = base_deps.with_env(EnvSource::from_pairs([(
        "ENCRYPTION_SECRET",
        "ops-test-encryption-secret",
    )]));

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

    // 2. Stale connected Probe -> disconnected
    let probe_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Probe"
           (version, "projectId", key, name, slug, "probeVersion", "connectionStatus", "lastAlive")
           VALUES (1, $1, 'k', 'US-East', $2, '18.7.0', 'connected', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(format!("probe-{}", Uuid::new_v4().simple()))
    .bind(now - ChronoDuration::minutes(15))
    .fetch_one(&pool)
    .await?;

    // 3. Stale discovered InventoryItem (KubernetesPod >24h) vs manual InventoryItem (must NOT be pruned!)
    let stale_pod_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "InventoryItem"
           (version, "projectId", "entityType", "entityKey", "displayName", source, "firstSeenAt", "lastSeenAt")
           VALUES (1, $1, 'KubernetesPod', 'k8s:pod:stale', 'stale-pod', 'discovered', $2, $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now - ChronoDuration::hours(48))
    .fetch_one(&pool)
    .await?;
    let manual_item_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "InventoryItem"
           (version, "projectId", "entityType", "entityKey", "displayName", source, "firstSeenAt", "lastSeenAt")
           VALUES (1, $1, 'KubernetesPod', 'k8s:pod:manual', 'manual-pod', 'manual', $2, $2) RETURNING _id"#,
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
        2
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
    // A server that makes no checks of OneUptime Health records none
    // (`health_record.rs` records the checks a server makes).
    assert_eq!(
        run_job(&deps, "InstanceHealth:RecordFindings", JobDeadline::none())
            .await?
            .records_processed,
        0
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
        r#"SELECT "currentMonitorStatusId", "incomingRequestSecretKey", "incomingRequestSecretKeyHash" FROM "Monitor" WHERE _id = $1"#,
    )
    .bind(monitor_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        mon_row.try_get::<Uuid, _>("currentMonitorStatusId")?,
        off_status
    );
    let stored_mon_key: String = mon_row.try_get("incomingRequestSecretKey")?;
    assert!(stored_mon_key.starts_with(ou_crypto::ENCRYPTED_VALUE_PREFIX));
    assert_eq!(
        mon_row
            .try_get::<Option<String>, _>("incomingRequestSecretKeyHash")?
            .as_deref(),
        Some(
            ou_crypto::legacy_hash_bare("secret-monitor-key", "ops-test-encryption-secret")
                .as_str()
        )
    );

    let probe_status: String =
        sqlx::query_scalar(r#"SELECT "connectionStatus" FROM "Probe" WHERE _id = $1"#)
            .bind(probe_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(probe_status, "disconnected");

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
    // Unported: the jobs `ou-domain-incidents` owns, and those the not-ported register says
    // are not run.
    assert_eq!(
        init.catalog.unported.len(),
        ou_workers::catalog::core_job_catalog()
            .iter()
            .filter(|spec| {
                ou_workers::executors::on_call::REPLACED_BY_DOMAIN_INCIDENTS.contains(&spec.name)
                    || ou_workers::not_ported::is_not_run(spec.name)
            })
            .count()
    );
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
    // MonitorOwnerAdded has no direct resume sender in this worker, so a stalled
    // Pending row must be marked Failed / NotWritten rather than falsely marked Sent (#14407).
    assert_eq!(delivery_row.try_get::<String, _>("status")?, "Failed");
    assert_eq!(
        delivery_row
            .try_get::<Option<String>, _>("feedStatus")?
            .as_deref(),
        Some("NotWritten")
    );
    assert_eq!(delivery_row.try_get::<i32, _>("attempts")?, 2);

    // Silence unused import warning for json!
    let _ = json!({});
    Ok(())
}

#[tokio::test]
async fn incident_sla_note_reminders_postmortem_settle_episodes_and_owner_fallback_work_end_to_end(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, vec![]);
    let now = Utc::now();
    let project_id = create_project(&pool, "Wave4-14089-Project").await?;
    let user_id = create_user(&pool).await?;
    let private_other_user_id = create_user(&pool).await?;

    // Set up ProjectOwner team + accepted member + verified UserEmail + default settings.
    let team_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Team" (version, "projectId", name, slug)
           VALUES (1, $1, 'Owners', 'owners') RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" (version, "projectId", "teamId", permission, "isBlockPermission")
           VALUES (1, $1, $2, 'ProjectOwner', FALSE)"#,
    )
    .bind(project_id)
    .bind(team_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" (version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES (1, $1, $2, $3, TRUE)"#,
    )
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    let member_team_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Team" (version, "projectId", name, slug)
           VALUES (1, $1, 'Members', 'members') RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" (version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES (1, $1, $2, $3, TRUE)"#,
    )
    .bind(project_id)
    .bind(member_team_id)
    .bind(private_other_user_id)
    .execute(&pool)
    .await?;

    for (uid, email) in [
        (user_id, "owner@example.com"),
        (private_other_user_id, "outsider@example.com"),
    ] {
        sqlx::query(
            r#"INSERT INTO "UserEmail" (version, "projectId", "userId", email, "isVerified", "verificationCode")
               VALUES (1, $1, $2, $3, TRUE, '000000')"#,
        )
        .bind(project_id)
        .bind(uid)
        .bind(email)
        .execute(&pool)
        .await?;
    }

    // Seed Incident/Alert states & severities
    let inc_created = create_incident_state(&pool, project_id, "Created", 1, true, false).await?;
    let inc_sev = create_incident_severity(&pool, project_id).await?;
    let al_created = create_alert_state(&pool, project_id, "Open", 1, true, false).await?;
    let al_ack: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AlertState"
           (version, "projectId", name, color, "order",
            "isCreatedState", "isAcknowledgedState", "isResolvedState")
           VALUES (1, $1, 'Acknowledged', '#ffaa00', 2, FALSE, TRUE, FALSE) RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let al_resolved = create_alert_state(&pool, project_id, "Resolved", 3, false, true).await?;
    let al_sev = create_alert_severity(&pool, project_id).await?;

    // 1. SLA Note Reminders: public + private incidents; private incident MUST skip public note!
    let public_inc: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Incident"
           (version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId",
            "isPrivate", "isOwnerNotifiedOfResourceCreation", "createdAt", "incidentNumber",
            "nextReminderNotificationAt", "enableReminders")
           VALUES (1, $1, 'DB *Outage*', 'db-outage', $2, $3, FALSE, FALSE, $4, 42, $5, TRUE) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(inc_created)
    .bind(inc_sev)
    .bind(now - ChronoDuration::minutes(10))
    .bind(now - ChronoDuration::minutes(5))
    .fetch_one(&pool)
    .await?;
    let private_inc: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Incident"
           (version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId",
            "isPrivate", "isOwnerNotifiedOfResourceCreation", "createdAt", "incidentNumber")
           VALUES (1, $1, 'Secret Breach', 'secret-breach', $2, $3, TRUE, TRUE, $4, 43) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(inc_created)
    .bind(inc_sev)
    .bind(now - ChronoDuration::minutes(10))
    .fetch_one(&pool)
    .await?;

    let sla_rule: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentSlaRule"
           (version, "projectId", name, "order", "isEnabled",
            "internalNoteReminderIntervalInMinutes", "publicNoteReminderIntervalInMinutes",
            "internalNoteReminderTemplate", "publicNoteReminderTemplate",
            "atRiskThresholdInPercentage")
           VALUES (1, $1, 'SLA Reminders', 1, TRUE, 10, 10,
                   'Internal check: {{incidentNumber}} {{incidentTitle}} [{{slaStatus}}]',
                   'Public update: {{incidentNumber}} {{incidentTitle}}',
                   80) RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;

    let public_sla: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentSla"
           (version, "projectId", "incidentId", "incidentSlaRuleId", status, "slaStartedAt",
            "responseDeadline", "resolutionDeadline", "respondedAt")
           VALUES (1, $1, $2, $3, 'On Track', $4, $5, $6, $7) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(public_inc)
    .bind(sla_rule)
    .bind(now - ChronoDuration::minutes(90))
    .bind(now - ChronoDuration::minutes(60))
    .bind(now + ChronoDuration::minutes(10)) // 90/100 = 90% >= 80% -> At Risk via resolution deadline!
    .bind(now - ChronoDuration::minutes(70))
    .fetch_one(&pool)
    .await?;
    let private_sla: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentSla"
           (version, "projectId", "incidentId", "incidentSlaRuleId", status, "slaStartedAt")
           VALUES (1, $1, $2, $3, 'On Track', $4) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(private_inc)
    .bind(sla_rule)
    .bind(now - ChronoDuration::minutes(30))
    .fetch_one(&pool)
    .await?;

    assert_eq!(
        run_job(&deps, "IncidentSla:CheckSlaBreaches", JobDeadline::none())
            .await?
            .records_processed,
        1
    );
    let pub_sla_status: String =
        sqlx::query_scalar(r#"SELECT status FROM "IncidentSla" WHERE _id = $1"#)
            .bind(public_sla)
            .fetch_one(&pool)
            .await?;
    assert_eq!(pub_sla_status, "At Risk");

    assert_eq!(
        run_job(&deps, "IncidentSla:SendNoteReminders", JobDeadline::none())
            .await?
            .records_processed,
        3 // 2 internal notes (public + private) + 1 public note (public only!)
    );
    let pub_internal_note: String = sqlx::query_scalar(
        r#"SELECT note FROM "IncidentInternalNote" WHERE "incidentId" = $1 LIMIT 1"#,
    )
    .bind(public_inc)
    .fetch_one(&pool)
    .await?;
    assert!(pub_internal_note.contains(r"DB \*Outage\*"));
    assert!(pub_internal_note.contains("#42"));

    let private_public_notes: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "IncidentPublicNote" WHERE "incidentId" = $1"#)
            .bind(private_inc)
            .fetch_one(&pool)
            .await?;
    assert_eq!(private_public_notes, 0);
    let private_pub_ts: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "lastPublicNoteReminderSentAt" FROM "IncidentSla" WHERE _id = $1"#,
    )
    .bind(private_sla)
    .fetch_one(&pool)
    .await?;
    assert!(
        private_pub_ts.is_none(),
        "private incident must not advance lastPublicNoteReminderSentAt"
    );

    // 2. Empty AlertEpisode is NOT auto-resolved; all-acknowledged episode auto-acknowledges (#13511);
    //    inactive AlertEpisode resolves AND cascades resolution to its open member alert.
    let empty_ep: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AlertEpisode"
           (version, "projectId", title, "currentAlertStateId", "alertSeverityId", "allAlertsResolvedAt")
           VALUES (1, $1, 'Empty Episode', $2, $3, $4) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(al_created)
    .bind(al_sev)
    .bind(now - ChronoDuration::minutes(10))
    .fetch_one(&pool)
    .await?;

    let ack_alert: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Alert"
           (version, "projectId", title, "currentAlertStateId", "alertSeverityId")
           VALUES (1, $1, 'Acked Alert', $2, $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(al_ack)
    .bind(al_sev)
    .fetch_one(&pool)
    .await?;
    let ack_ep: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AlertEpisode"
           (version, "projectId", title, "currentAlertStateId", "alertSeverityId")
           VALUES (1, $1, 'Ack Episode', $2, $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(al_created)
    .bind(al_sev)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertEpisodeMember" (version, "projectId", "alertEpisodeId", "alertId")
           VALUES (1, $1, $2, $3)"#,
    )
    .bind(project_id)
    .bind(ack_ep)
    .bind(ack_alert)
    .execute(&pool)
    .await?;

    assert_eq!(
        run_job(&deps, "AlertEpisode:AutoResolve", JobDeadline::none())
            .await?
            .records_processed,
        0
    );
    let empty_state: Uuid =
        sqlx::query_scalar(r#"SELECT "currentAlertStateId" FROM "AlertEpisode" WHERE _id = $1"#)
            .bind(empty_ep)
            .fetch_one(&pool)
            .await?;
    assert_eq!(empty_state, al_created, "empty episode must stay open");
    let ack_ep_state: Uuid =
        sqlx::query_scalar(r#"SELECT "currentAlertStateId" FROM "AlertEpisode" WHERE _id = $1"#)
            .bind(ack_ep)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        ack_ep_state, al_ack,
        "episode with all acknowledged members must auto-acknowledge"
    );

    let inactive_rule: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AlertGroupingRule"
           (version, "projectId", name, priority, "isEnabled",
            "enableInactivityTimeout", "inactivityTimeoutMinutes")
           VALUES (1, $1, 'Inactive Timeout', 1, TRUE, TRUE, 30) RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let open_member_alert: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Alert"
           (version, "projectId", title, "currentAlertStateId", "alertSeverityId")
           VALUES (1, $1, 'Open Member', $2, $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(al_created)
    .bind(al_sev)
    .fetch_one(&pool)
    .await?;
    let inactive_ep: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AlertEpisode"
           (version, "projectId", title, "currentAlertStateId", "alertSeverityId",
            "alertGroupingRuleId", "lastAlertAddedAt")
           VALUES (1, $1, 'Stale Episode', $2, $3, $4, $5) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(al_created)
    .bind(al_sev)
    .bind(inactive_rule)
    .bind(now - ChronoDuration::minutes(60))
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertEpisodeMember" (version, "projectId", "alertEpisodeId", "alertId")
           VALUES (1, $1, $2, $3)"#,
    )
    .bind(project_id)
    .bind(inactive_ep)
    .bind(open_member_alert)
    .execute(&pool)
    .await?;

    assert_eq!(
        run_job(
            &deps,
            "AlertEpisode:ResolveInactiveEpisodes",
            JobDeadline::none()
        )
        .await?
        .records_processed,
        1
    );
    let member_state: Uuid =
        sqlx::query_scalar(r#"SELECT "currentAlertStateId" FROM "Alert" WHERE _id = $1"#)
            .bind(open_member_alert)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        member_state, al_resolved,
        "ResolveInactiveEpisodes must cascade resolution to open members"
    );

    // 3. PostmortemComment:SendMentionNotifications atomic merge + private incident filtering.
    let comment_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentPostmortemComment"
           (version, "projectId", "incidentId", note, "mentionedUserIds",
            "notifiedUserIds", "isMentionNotificationPending", "createdByUserId")
           VALUES (1, $1, $2, 'Please review root cause.', $3::jsonb, '[]'::jsonb, TRUE, $4)
           RETURNING _id"#,
    )
    .bind(project_id)
    .bind(private_inc)
    .bind(json!([
        user_id.to_string(),
        private_other_user_id.to_string()
    ]))
    .bind(Uuid::new_v4())
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        run_job(
            &deps,
            "PostmortemComment:SendMentionNotifications",
            JobDeadline::none()
        )
        .await?
        .records_processed,
        1
    );
    let pending_after: bool = sqlx::query_scalar(
        r#"SELECT "isMentionNotificationPending" FROM "IncidentPostmortemComment" WHERE _id = $1"#,
    )
    .bind(comment_id)
    .fetch_one(&pool)
    .await?;
    assert!(!pending_after);
    // ProjectOwner received mention setting + email attempt; non-owner outsider on private incident did NOT!
    let owner_mention_setting: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "UserNotificationSetting"
               WHERE "projectId" = $1 AND "userId" = $2
                 AND "eventType" = 'Send notification when someone mentions me in a postmortem'
           )"#,
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_one(&pool)
    .await?;
    assert!(owner_mention_setting);
    let outsider_mention_setting: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "UserNotificationSetting"
               WHERE "projectId" = $1 AND "userId" = $2
                 AND "eventType" = 'Send notification when someone mentions me in a postmortem'
           )"#,
    )
    .bind(project_id)
    .bind(private_other_user_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        !outsider_mention_setting,
        "private incident must not notify unprivileged project members"
    );

    // 4. IncidentOwner:SendCreatedResourceEmail falls back to ProjectOwner when unowned,
    //    records OwnerNotificationDelivery(isProjectOwner=true), and writes IncidentFeed.
    //    IncidentOwner:SendUnresolvedReminderNotification schedules next reminder from rule.
    sqlx::query(
        r#"INSERT INTO "UserNotificationSetting"
           (version, "projectId", "userId", "eventType", "alertByEmail")
           VALUES (1, $1, $2, 'Send incident created notification when I am the owner of the incident', TRUE),
                  (1, $1, $2, 'Send reminder notification when an incident I own is still open', TRUE)"#,
    )
    .bind(project_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentReminderRule"
           (version, "projectId", name, "order", "isEnabled", "reminderIntervalInMinutes", "stopRemindersOnState")
           VALUES (1, $1, 'Hourly Reminder', 1, TRUE, 60, 'Resolved')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    assert_eq!(
        run_job(
            &deps,
            "IncidentOwner:SendCreatedResourceEmail",
            JobDeadline::none()
        )
        .await?
        .records_processed,
        1
    );
    let delivery_is_po: bool = sqlx::query_scalar(
        r#"SELECT "isProjectOwner" FROM "OwnerNotificationDelivery"
           WHERE "resourceId" = $1 AND kind = 'IncidentCreated' AND "userId" = $2"#,
    )
    .bind(public_inc)
    .bind(user_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        delivery_is_po,
        "unowned incident must fall back to ProjectOwner"
    );

    assert_eq!(
        run_job(
            &deps,
            "IncidentOwner:SendUnresolvedReminderNotification",
            JobDeadline::none()
        )
        .await?
        .records_processed,
        1
    );
    let next_rem: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "nextReminderNotificationAt" FROM "Incident" WHERE _id = $1"#)
            .bind(public_inc)
            .fetch_one(&pool)
            .await?;
    assert!(
        next_rem.is_some_and(|t| t > now + ChronoDuration::minutes(50)),
        "recurring reminder rule must schedule nextReminderNotificationAt ~60m ahead"
    );
    let email_logs: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "EmailLog" WHERE "projectId" = $1 AND "incidentId" = $2"#,
    )
    .bind(project_id)
    .bind(public_inc)
    .fetch_one(&pool)
    .await?;
    assert!(
        email_logs >= 2,
        "expected EmailLog entries for both created owner fallback and unresolved reminder, got {email_logs}"
    );
    Ok(())
}

#[tokio::test]
async fn probe_offline_report_consumer_emails_once_per_day_and_honors_billing_and_ping_only(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, vec![]);
    let project_id = create_project(&pool, "ProbeOfflineProj").await?;
    let owner_id = create_user(&pool).await?;

    let team_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Team" (version, "projectId", name, slug)
           VALUES (1, $1, 'Owners', 'owners') RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" (version, "projectId", "teamId", permission, "isBlockPermission")
           VALUES (1, $1, $2, 'ProjectOwner', FALSE)"#,
    )
    .bind(project_id)
    .bind(team_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" (version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES (1, $1, $2, $3, TRUE)"#,
    )
    .bind(project_id)
    .bind(team_id)
    .bind(owner_id)
    .execute(&pool)
    .await?;

    let probe_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Probe"
           (version, key, name, description, slug, "probeVersion", "projectId", "isGlobalProbe")
           VALUES (1, 'probe-key-1', 'Custom-Edge', 'Edge probe', 'custom-edge', '1.0.0', $1, FALSE)
           RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;

    // Enqueue onto raw Postgres `ou_jobs` queue "probe-offline-report" (exact `ou-ingest` shape!).
    let pg_queue = Arc::new(ou_workers::PgQueueBackend::new(pool.clone()));
    pg_queue.ensure_schema().await?;
    let env = EnvSource::from_pairs([("APP_VERSION", "18.8.0"), ("WORKER_QUEUES", "all")]);
    let runtime = WorkerRuntime::new(
        WorkerConfig::from_env(&env),
        pg_queue.clone(),
        Arc::new(ou_workers::execution::InMemoryCronLeaseStore::new()),
        Arc::clone(&deps.cache),
        Arc::new(ou_workers::execution::InMemoryProcessRegistry::new()),
        Arc::new(ou_workers::execution::InMemoryRunRecorder::new()),
        Arc::new(OwnerNotificationDispatcher::with_default_jobs(Arc::new(
            PgOwnerProbeRunner::new(pool.clone()),
        ))),
    );
    ou_workers::register_queue_consumers(&runtime, &deps);
    runtime.also_work(QueueName::MonitorIngest);
    runtime
        .boot(true, true, &NoopBootMigrationHooks, &[])
        .await?;

    // 1. Ping-only report -> zero emails!
    pg_queue
        .enqueue(&ou_jobs::EnqueueJob::new(
            ou_workers::consumers::probe_offline::PROBE_OFFLINE_REPORT_QUEUE,
            json!({
                "probeId": probe_id.to_string(),
                "statusReport": {
                    "isWebsiteCheckOffline": false,
                    "isPortCheckOffline": false,
                    "isPingCheckOffline": true
                }
            }),
        ))
        .await?;
    let first = runtime
        .process_next_raw_job(
            ou_workers::consumers::probe_offline::PROBE_OFFLINE_REPORT_QUEUE,
            QueueName::MonitorIngest,
            ou_workers::consumers::probe_offline::PROBE_OFFLINE_REPORT_QUEUE,
        )
        .await?;
    assert!(first.is_some());
    let logs_after_ping: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "EmailLog""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(logs_after_ping, 0, "ping-only report must not send email");

    // 2. Website + Port offline report -> sends 1 email to ProjectOwner.
    let offline_payload = json!({
        "probeId": probe_id.to_string(),
        "statusReport": {
            "isWebsiteCheckOffline": true,
            "isPortCheckOffline": true,
            "isPingCheckOffline": true,
            "hostname": "probe-node-1"
        }
    });
    pg_queue
        .enqueue(&ou_jobs::EnqueueJob::new(
            ou_workers::consumers::probe_offline::PROBE_OFFLINE_REPORT_QUEUE,
            offline_payload.clone(),
        ))
        .await?;
    let second = runtime
        .process_next_raw_job(
            ou_workers::consumers::probe_offline::PROBE_OFFLINE_REPORT_QUEUE,
            QueueName::MonitorIngest,
            ou_workers::consumers::probe_offline::PROBE_OFFLINE_REPORT_QUEUE,
        )
        .await?;
    assert!(second.is_some());
    let logs_after_first: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "EmailLog""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(logs_after_first, 1, "first offline report must email owner");

    // 3. Second report same day -> suppressed by claim_todays_email!
    pg_queue
        .enqueue(&ou_jobs::EnqueueJob::new(
            ou_workers::consumers::probe_offline::PROBE_OFFLINE_REPORT_QUEUE,
            offline_payload.clone(),
        ))
        .await?;
    let third = runtime
        .process_next_raw_job(
            ou_workers::consumers::probe_offline::PROBE_OFFLINE_REPORT_QUEUE,
            QueueName::MonitorIngest,
            ou_workers::consumers::probe_offline::PROBE_OFFLINE_REPORT_QUEUE,
        )
        .await?;
    assert!(third.is_some());
    let logs_after_dup: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "EmailLog""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        logs_after_dup, 1,
        "daily dedup must suppress duplicate offline email for same probe"
    );

    // 4. Billing enabled -> no email even for a fresh global probe.
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" (_id, version, "adminNotificationEmail")
           VALUES ($1, 1, 'admin@example.com')
           ON CONFLICT (_id) DO UPDATE SET "adminNotificationEmail" = EXCLUDED."adminNotificationEmail""#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;
    let global_probe_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Probe"
           (version, key, name, description, slug, "probeVersion", "isGlobalProbe")
           VALUES (1, 'global-key-1', 'Global-1', 'Global probe', 'global-1', '1.0.0', TRUE)
           RETURNING _id"#,
    )
    .fetch_one(&pool)
    .await?;
    let billing_deps = deps.clone().with_billing_enabled(true);
    ou_workers::consumers::probe_offline::handle_probe_offline_report(
        &billing_deps,
        &json!({
            "probeId": global_probe_id.to_string(),
            "statusReport": { "isWebsiteCheckOffline": true }
        }),
    )
    .await?;
    let logs_after_cloud: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "EmailLog""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        logs_after_cloud, 1,
        "billing_enabled=true must skip probe offline email"
    );
    Ok(())
}

#[tokio::test]
async fn llm_log_retention_honors_cloud_30d_and_self_hosted_run_log_retention() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (self_hosted_deps, _cache) = deps(&pool, vec![]);
    let cloud_deps = self_hosted_deps.clone().with_billing_enabled(true);
    let project_id = create_project(&pool, "LlmLogRetentionProj").await?;
    let now = Utc::now();

    let insert_llm_log = |age_days: i64| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, Uuid>(
                r#"INSERT INTO "LlmLog"
                   (version, "projectId", status, "createdAt", "updatedAt")
                   VALUES (1, $1, 'Success', $2, $2) RETURNING _id"#,
            )
            .bind(project_id)
            .bind(now - ChronoDuration::days(age_days))
            .fetch_one(&pool)
            .await
        }
    };

    let very_old = insert_llm_log(120).await?;
    let mid_old = insert_llm_log(45).await?;
    let fresh = insert_llm_log(5).await?;

    // 1. Self-hosted with GlobalConfig.runLogRetentionInDays = NULL -> keep everything!
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" (_id, version, "runLogRetentionInDays", "notificationLogRetentionInDays", "aiHistoryRetentionInDays")
           VALUES ($1, 1, NULL, NULL, NULL)
           ON CONFLICT (_id) DO UPDATE SET "runLogRetentionInDays" = NULL, "notificationLogRetentionInDays" = NULL, "aiHistoryRetentionInDays" = NULL"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;
    run_job(
        &self_hosted_deps,
        "HardDelete:HardDeleteOlderItemsInDatabase",
        JobDeadline::none(),
    )
    .await?;
    let count_keep: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "LlmLog""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        count_keep, 3,
        "NULL runLogRetentionInDays keeps all LlmLog rows"
    );

    // 2. Self-hosted with runLogRetentionInDays = 30 -> clamped to min 90d! Deletes 120d row, keeps 45d & 5d.
    sqlx::query(r#"UPDATE "GlobalConfig" SET "runLogRetentionInDays" = 30 WHERE _id = $1"#)
        .bind(Uuid::nil())
        .execute(&pool)
        .await?;
    run_job(
        &self_hosted_deps,
        "HardDelete:HardDeleteOlderItemsInDatabase",
        JobDeadline::none(),
    )
    .await?;
    let remaining_ids: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT _id FROM "LlmLog" ORDER BY "createdAt" ASC"#)
            .fetch_all(&pool)
            .await?;
    assert!(!remaining_ids.contains(&very_old));
    assert!(
        remaining_ids.contains(&mid_old),
        "45d row must survive 90d min clamp"
    );
    assert!(remaining_ids.contains(&fresh));

    // 3. Cloud (billing_enabled = true) -> fixed 30d window! Deletes 45d row, keeps 5d row.
    run_job(
        &cloud_deps,
        "HardDelete:HardDeleteOlderItemsInDatabase",
        JobDeadline::none(),
    )
    .await?;
    let cloud_remaining: Vec<Uuid> = sqlx::query_scalar(r#"SELECT _id FROM "LlmLog""#)
        .fetch_all(&pool)
        .await?;
    assert_eq!(cloud_remaining, vec![fresh]);
    Ok(())
}

/// `#13881` (workers side): `HardDelete:HardDeleteOlderItemsInDatabase` purges
/// `TelemetryDsym` rows older than 400 days unconditionally on both self-hosted
/// and Cloud installations, while keeping fresher dSYM rows intact.
#[tokio::test]
async fn telemetry_dsym_400_day_retention_deletes_old_rows_on_all_installs() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = create_project(&pool, "DsymRetention").await?;
    let self_hosted_deps = deps(&pool, vec![]).0.with_billing_enabled(false);
    let cloud_deps = deps(&pool, vec![]).0.with_billing_enabled(true);

    let old_self_hosted = Uuid::new_v4();
    let old_cloud = Uuid::new_v4();
    let fresh = Uuid::new_v4();
    let insert_dsym = |id: Uuid, age_days: i64| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                r#"INSERT INTO "TelemetryDsym" (
                       "_id", "projectId", "debugId", "binaryName", "architecture",
                       "symbols", "version", "createdAt", "updatedAt"
                   ) VALUES ($1, $2, $3, 'MyApp', 'arm64', '{}', 1, NOW() - make_interval(days => $4), NOW())"#,
            )
            .bind(id)
            .bind(project_id)
            .bind(format!("dbg-{}", id.simple()))
            .bind(i32::try_from(age_days).unwrap_or(0))
            .execute(&pool)
            .await
        }
    };
    insert_dsym(old_self_hosted, 405).await?;
    insert_dsym(fresh, 30).await?;

    run_job(
        &self_hosted_deps,
        "HardDelete:HardDeleteOlderItemsInDatabase",
        JobDeadline::none(),
    )
    .await?;
    let after_self_hosted: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "_id" FROM "TelemetryDsym" WHERE "projectId" = $1"#)
            .bind(project_id)
            .fetch_all(&pool)
            .await?;
    assert_eq!(after_self_hosted, vec![fresh]);

    insert_dsym(old_cloud, 401).await?;
    run_job(
        &cloud_deps,
        "HardDelete:HardDeleteOlderItemsInDatabase",
        JobDeadline::none(),
    )
    .await?;
    let after_cloud: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "_id" FROM "TelemetryDsym" WHERE "projectId" = $1"#)
            .bind(project_id)
            .fetch_all(&pool)
            .await?;
    assert_eq!(after_cloud, vec![fresh]);
    Ok(())
}

/// `#14020`: Probe raw ingest queue consumers persist diagnostics, discovery scans,
/// packet-capture capabilities + PCAP files, host collections, connection test results
/// (wiping write-only secrets), and data security / observability scans on live Postgres.
#[tokio::test]
async fn probe_ingest_raw_queue_consumers_persist_results_and_wipe_test_secrets() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = create_project(&pool, "ProbeIngestQueues").await?;
    let (worker_deps, _cache) = deps(&pool, vec![]);

    let probe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "projectId", "name", "slug", "key", "probeVersion", "isGlobalProbe", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Edge Probe', $3, 'k', '1.0.0', FALSE, 1, NOW(), NOW())"#,
    )
    .bind(probe_id)
    .bind(project_id)
    .bind(format!("edge-probe-{}", probe_id.simple()))
    .execute(&pool)
    .await?;

    // 1. Packet capture capability on non-global project probe
    let cap_consumer = ProbeIngestQueueConsumer::new(
        worker_deps.clone(),
        ProbeIngestQueueKind::PacketCaptureCapability,
    );
    cap_consumer
        .process_payload(&json!({
            "probeId": probe_id.to_string(),
            "payload": {
                "packetCaptureCapability": {
                    "isEnabled": true,
                    "isToolAvailable": true,
                    "interfaces": ["eth0"]
                }
            }
        }))
        .await?;
    let stored_cap: Option<serde_json::Value> =
        sqlx::query_scalar(r#"SELECT "packetCaptureCapability" FROM "Probe" WHERE "_id" = $1"#)
            .bind(probe_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        stored_cap.as_ref().and_then(|v| v.get("isToolAvailable")),
        Some(&json!(true))
    );

    // 2. Packet capture completion writes private File + packetCount
    let capture_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "PacketCapture" ("_id", "projectId", "probeId", "name", "interfaceName", "status", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'Core Switch', 'eth0', 'Running', 1, NOW(), NOW())"#,
    )
    .bind(capture_id)
    .bind(project_id)
    .bind(probe_id)
    .execute(&pool)
    .await?;
    let mut pcap = Vec::new();
    pcap.extend_from_slice(&0xa1b2_c3d4_u32.to_le_bytes());
    pcap.extend_from_slice(&[0u8; 20]);
    pcap.extend_from_slice(&[0u8; 8]);
    pcap.extend_from_slice(&2u32.to_le_bytes());
    pcap.extend_from_slice(&2u32.to_le_bytes());
    pcap.extend_from_slice(&[0xaa, 0xbb]);
    let cap_done =
        ProbeIngestQueueConsumer::new(worker_deps.clone(), ProbeIngestQueueKind::PacketCapture);
    cap_done
        .process_payload(&json!({
            "probeId": probe_id.to_string(),
            "payload": {
                "packetCaptureId": capture_id.to_string(),
                "status": "Completed",
                "endReason": "MaxPacketsReached",
                "pcapBase64": BASE64_STANDARD.encode(&pcap)
            }
        }))
        .await?;
    let cap_row: (String, Option<i32>, Option<Uuid>) = sqlx::query_as(
        r#"SELECT "status", "packetCount", "fileId" FROM "PacketCapture" WHERE "_id" = $1"#,
    )
    .bind(capture_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(cap_row.0, "Completed");
    assert_eq!(cap_row.1, Some(1));
    assert!(
        cap_row.2.is_some(),
        "completed packet capture must store File"
    );

    // 3. Host connection test completes and wipes write-only credentials
    let host_test_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "HostConnectionTest" (
               "_id", "projectId", "probeId", "address", "protocol", "status",
               "password", "sshPrivateKey", "version", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, '10.0.0.5', 'SSH', 'Running', 'secret-pw', 'secret-key', 1, NOW(), NOW())"#,
    )
    .bind(host_test_id)
    .bind(project_id)
    .bind(probe_id)
    .execute(&pool)
    .await?;
    let host_test_consumer =
        ProbeIngestQueueConsumer::new(worker_deps.clone(), ProbeIngestQueueKind::HostTest);
    host_test_consumer
        .process_payload(&json!({
            "probeId": probe_id.to_string(),
            "result": {
                "hostConnectionTestId": host_test_id.to_string(),
                "succeeded": true,
                "summary": "SSH reachable"
            }
        }))
        .await?;
    let host_test_row: (String, Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT "status", "password", "sshPrivateKey" FROM "HostConnectionTest" WHERE "_id" = $1"#,
    )
    .bind(host_test_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(host_test_row.0, "Succeeded");
    assert_eq!(
        host_test_row.1, None,
        "password must be wiped on completion"
    );
    assert_eq!(
        host_test_row.2, None,
        "sshPrivateKey must be wiped on completion"
    );

    // 4. Data security scan creates DataSecurityScan + DataStoreFinding + updates DataStore
    let ds_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" (
               "_id", "projectId", "scanProbeId", "name", "storeKey", "kind",
               "version", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, 'Orders DB', $4, 'PostgreSQL', 1, NOW(), NOW())"#,
    )
    .bind(ds_id)
    .bind(project_id)
    .bind(probe_id)
    .bind(format!("orders-{}", ds_id.simple()))
    .execute(&pool)
    .await?;
    let sec_consumer =
        ProbeIngestQueueConsumer::new(worker_deps, ProbeIngestQueueKind::DataSecurity);
    sec_consumer
        .process_payload(&json!({
            "probeId": probe_id.to_string(),
            "result": {
                "dataStoreId": ds_id.to_string(),
                "succeeded": true,
                "findings": [{
                    "schemaName": "public",
                    "tableName": "users",
                    "columnName": "email",
                    "category": "Email"
                }]
            }
        }))
        .await?;
    let ds_row: (Option<String>, Option<i32>) = sqlx::query_as(
        r#"SELECT "contentScanStatus", "findingCount" FROM "DataStore" WHERE "_id" = $1"#,
    )
    .bind(ds_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(ds_row.0.as_deref(), Some("Succeeded"));
    assert_eq!(ds_row.1, Some(1));
    Ok(())
}

#[tokio::test]
async fn runbook_start_scheduled_runs_plans_creates_execution_enqueues_and_requeues_lost(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;

    let project_id = create_project(&pool, "Scheduled Runbook Project").await?;
    let runbook_id = Uuid::new_v4();
    let steps = json!([{
        "id": "step-1",
        "name": "Manual step",
        "stepType": "Manual",
        "order": 1,
        "instructions": "Inspect service health"
    }]);

    // Seed an enabled scheduled runbook without scheduleNextRunAt (unplanned).
    sqlx::query(
        r#"INSERT INTO "Runbook" (
               "_id", "createdAt", "updatedAt", "version", "projectId",
               "name", "slug", "isEnabled", "steps",
               "isScheduleEnabled", "scheduleCron", "scheduleTimezone",
               "scheduleOverlapPolicy", "scheduleMissedRunPolicy"
           ) VALUES ($1, NOW(), NOW(), 1, $2, 'Every Minute', $3, TRUE, $4, TRUE, '* * * * *', 'UTC', 'Skip', 'RunOnce')"#,
    )
    .bind(runbook_id)
    .bind(project_id)
    .bind(format!("every-minute-{}", runbook_id.simple()))
    .bind(&steps)
    .execute(&pool)
    .await?;

    let (worker_deps, _cache) = deps(&pool, Vec::new());

    // Pass 1: plans scheduleNextRunAt.
    let res1 = run_job(
        &worker_deps,
        "Runbook:StartScheduledRuns",
        JobDeadline::none(),
    )
    .await?;
    assert!(res1.records_processed >= 1);
    let planned_next: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "scheduleNextRunAt" FROM "Runbook" WHERE "_id" = $1"#)
            .bind(runbook_id)
            .fetch_one(&pool)
            .await?;
    assert!(
        planned_next.is_some(),
        "expected scheduleNextRunAt to be planned"
    );

    // Move scheduleNextRunAt into the past (1 minute ago, within missed grace) so it is due now.
    let due_at = Utc::now() - ChronoDuration::seconds(60);
    sqlx::query(r#"UPDATE "Runbook" SET "scheduleNextRunAt" = $2 WHERE "_id" = $1"#)
        .bind(runbook_id)
        .bind(due_at)
        .execute(&pool)
        .await?;

    // Pass 2: claims due run, inserts RunbookExecution (Schedule), advances scheduleNextRunAt, enqueues Runbook job.
    let res2 = run_job(
        &worker_deps,
        "Runbook:StartScheduledRuns",
        JobDeadline::none(),
    )
    .await?;
    assert!(res2.records_processed >= 1);

    let exec_row: (Uuid, String, String, Option<serde_json::Value>) = sqlx::query_as(
        r#"SELECT "_id", "status", "triggerType", "triggerDetails"
           FROM "RunbookExecution"
           WHERE "runbookId" = $1"#,
    )
    .bind(runbook_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(exec_row.1, "Scheduled");
    assert_eq!(exec_row.2, "Schedule");
    assert!(exec_row
        .3
        .as_ref()
        .and_then(|v| v.get("scheduledFor"))
        .is_some());

    let queued_jobs: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ou_jobs"
           WHERE "queue" = 'Runbook'
             AND "status" = 'queued'
             AND "payload"->>'runbookExecutionId' = $1"#,
    )
    .bind(exec_row.0.to_string())
    .fetch_one(&pool)
    .await?;
    assert_eq!(queued_jobs, 1);

    let advanced_next: chrono::DateTime<Utc> =
        sqlx::query_scalar(r#"SELECT "scheduleNextRunAt" FROM "Runbook" WHERE "_id" = $1"#)
            .bind(runbook_id)
            .fetch_one(&pool)
            .await?;
    assert!(advanced_next > Utc::now() - ChronoDuration::seconds(5));

    // Simulate a lost queue job older than 5 minutes and verify Runbook:RequeueLostScheduledRuns re-enqueues it.
    sqlx::query(r#"DELETE FROM "ou_jobs" WHERE "queue" = 'Runbook'"#)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"UPDATE "RunbookExecution"
           SET "createdAt" = NOW() - INTERVAL '10 minutes'
           WHERE "_id" = $1"#,
    )
    .bind(exec_row.0)
    .execute(&pool)
    .await?;

    let requeued = run_job(
        &worker_deps,
        "Runbook:RequeueLostScheduledRuns",
        JobDeadline::none(),
    )
    .await?;
    assert!(requeued.records_processed >= 1);
    let requeued_jobs: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ou_jobs"
           WHERE "queue" = 'Runbook'
             AND "status" = 'queued'
             AND "payload"->>'runbookExecutionId' = $1"#,
    )
    .bind(exec_row.0.to_string())
    .fetch_one(&pool)
    .await?;
    assert_eq!(requeued_jobs, 1);
    let requeue_count: i32 =
        sqlx::query_scalar(r#"SELECT "requeueCount" FROM "RunbookExecution" WHERE "_id" = $1"#)
            .bind(exec_row.0)
            .fetch_one(&pool)
            .await?;
    assert_eq!(requeue_count, 1);
    Ok(())
}
