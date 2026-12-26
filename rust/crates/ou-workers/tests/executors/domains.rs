//! Live PostgreSQL integration tests exercising production domain executors
//! across on-call, incidents/alerts/episodes/SLA/postmortem, status pages,
//! monitors/probes/SLO, telemetry/RUM/LLM, AI/auto-remediation/health/workflow/
//! runbook/runner/certificates/hard-delete, owner notifications, and security /
//! infrastructure sweeps.

use crate::fixtures::{
    deps, has_been_up, mail_to, run_job, run_waiting_jobs, server_email, Mailbox, TestResult,
};
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use chrono::{Duration as ChronoDuration, Utc};
use ou_config::EnvSource;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::consumers::probe_ingest_queues::{ProbeIngestQueueConsumer, ProbeIngestQueueKind};
use ou_workers::consumers::probe_offline::PROBE_OFFLINE_NOTICE_JOB_NAME;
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
    let told = ou_db_pg::testing::ToldWorkflows::install(&pool);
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
    // The workflows that wait for its end start on it.
    assert_eq!(
        told.deleted("OnCallDutyPolicyTimeLog"),
        [old_ended_time_log_id.to_string()]
    );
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
    let _al_created = create_alert_state(&pool, project_id, "Created", 1, true, false).await?;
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
    // One of the same age that is not stuck: how far it has come is kept, and the next run of its
    // job goes on with it (#18834).
    let sent_on: Uuid = sqlx::query_scalar(
        r#"WITH sent_on AS (
               INSERT INTO "Incident"
                   (version, "projectId", title, slug, "currentIncidentStateId",
                    "incidentSeverityId", "subscriberNotificationStatusOnIncidentCreated",
                    "subscriberNotificationClaimedAtOnIncidentCreated")
               SELECT version, "projectId", title, slug || '-2', "currentIncidentStateId",
                      "incidentSeverityId", "subscriberNotificationStatusOnIncidentCreated",
                      "subscriberNotificationClaimedAtOnIncidentCreated"
               FROM "Incident" WHERE _id = $1
               RETURNING _id)
           INSERT INTO "ou_subscriber_sendings"
               (id, project_id, record_table, status_column, record_id)
           SELECT gen_random_uuid(), $2, 'Incident',
                  'subscriberNotificationStatusOnIncidentCreated', _id
           FROM sent_on RETURNING record_id"#,
    )
    .bind(open_inc_id)
    .bind(project_id)
    .fetch_one(&pool)
    .await?;

    // 3. Old resolved alert (AlertEpisode:AutoResolve & IncidentSla:* are owned by
    //    `ou-domain-incidents` and listed in `RUN_BY_A_DOMAIN_CRATE`).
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
    let status: String = sqlx::query_scalar(
        r#"SELECT "subscriberNotificationStatusOnIncidentCreated" FROM "Incident" WHERE _id = $1"#,
    )
    .bind(sent_on)
    .fetch_one(&pool)
    .await?;
    assert_eq!(status, "InProgress");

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

    // 1. Monitor whose earlier status row was left open by a later one (two results
    // milliseconds apart), so its current status is not the later one's, + raw secret key
    // needing at-rest hash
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
    for (status, starts_at) in [
        (op_status, now - ChronoDuration::hours(1)),
        (off_status, now),
    ] {
        sqlx::query(
            r#"INSERT INTO "MonitorStatusTimeline"
               (version, "projectId", "monitorId", "monitorStatusId", "startsAt")
               VALUES (1, $1, $2, $3, $4)"#,
        )
        .bind(project_id)
        .bind(monitor_id)
        .bind(status)
        .bind(starts_at)
        .execute(&pool)
        .await?;
    }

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
    has_been_up(&deps).await?;
    assert_eq!(
        run_job(&deps, "Probe:UpdateConnectionStatus", JobDeadline::none())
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

    // TelemetryEntity:PruneStaleEntities, SecurityBlocklist:ExpireSecurityBlocks, and
    // SecurityCases:{ReviewAiHolds,CheckResponseTargets} are owned by `ou-telemetry-jobs` and
    // `ou-domain-platform` (`RUN_BY_A_DOMAIN_CRATE`) and have no fallback executor in `ou-workers`.
    for domain_job in [
        "TelemetryEntity:PruneStaleEntities",
        "SecurityBlocklist:ExpireSecurityBlocks",
        "SecurityCases:ReviewAiHolds",
        "SecurityCases:CheckResponseTargets",
    ] {
        assert!(ou_workers::catalog::is_run_by_a_domain_crate(domain_job));
    }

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
    // The startup jobs this test drains include the update check, which asks
    // GitHub; no test does (`update_check.rs` runs it against a stand-in).
    let deps = deps.with_env(EnvSource::from_pairs([("DISABLE_UPDATE_CHECK", "true")]));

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
    // Unported: the jobs `ou-domain-incidents` owns, those a domain crate runs, and those the
    // not-ported register says are not run.
    assert_eq!(
        init.catalog.unported.len(),
        ou_workers::catalog::core_job_catalog()
            .iter()
            .filter(|spec| {
                ou_workers::executors::on_call::REPLACED_BY_DOMAIN_INCIDENTS.contains(&spec.name)
                    || ou_workers::catalog::is_run_by_a_domain_crate(spec.name)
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

    // Seed Incident state & severity
    let inc_created = create_incident_state(&pool, project_id, "Created", 1, true, false).await?;
    let inc_sev = create_incident_severity(&pool, project_id).await?;

    // IncidentSla:*, AlertEpisode:*, IncidentEpisode:* are owned by `ou-domain-incidents`
    // (`RUN_BY_A_DOMAIN_CRATE`) and tested directly in `ou-domain-incidents`.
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
    let (told, waiting) = run_waiting_jobs(&deps, "PostmortemComment:TellMentioned").await?;
    assert_eq!(told + waiting.len(), 1, "{waiting:?}");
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
    //    (The unresolved reminders are `ou_domain_incidents`', and tested there.)
    sqlx::query(
        r#"INSERT INTO "UserNotificationSetting"
           (version, "projectId", "userId", "eventType", "alertByEmail")
           VALUES (1, $1, $2, 'Send incident created notification when I am the owner of the incident', TRUE)"#,
    )
    .bind(project_id)
    .bind(user_id)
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

    let email_logs: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "EmailLog" WHERE "projectId" = $1 AND "incidentId" = $2"#,
    )
    .bind(project_id)
    .bind(public_inc)
    .fetch_one(&pool)
    .await?;
    assert!(
        email_logs >= 1,
        "expected an EmailLog entry for the created owner fallback, got {email_logs}"
    );
    Ok(())
}

#[tokio::test]
async fn probe_offline_report_consumer_emails_once_per_day_and_honors_billing_and_ping_only(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, vec![]);
    let deps = deps.with_mail_service(mail_to(&pool, &Arc::new(Mailbox::default())));
    server_email(&pool).await?;
    // What a report owes is told by a job of its own.
    let tell = || run_waiting_jobs(&deps, PROBE_OFFLINE_NOTICE_JOB_NAME);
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
    assert_eq!(tell().await?, (0, Vec::new()));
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
    assert_eq!(tell().await?, (1, Vec::new()));
    let logs_after_first: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "EmailLog""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(logs_after_first, 1, "first offline report must email owner");

    // 3. Second report same day -> the day is claimed!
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
    assert_eq!(tell().await?, (1, Vec::new()));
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
    assert_eq!(tell().await?, (0, Vec::new()));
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

    // 1. Packet capture capability on non-global project probe (sanitized as Node did)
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
                    "unknownKey": "dropped",
                    "interfaces": [
                        { "name": "-w", "addresses": [] },
                        { "name": "eth0", "addresses": ["10.0.0.2/24", "not-an-ip"], "isUp": true }
                    ],
                    "limits": {
                        "maxDurationInSeconds": 999999,
                        "maxPackets": 500
                    }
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
        stored_cap,
        Some(json!({
            "isEnabled": true,
            "isToolAvailable": true,
            "interfaces": [
                { "name": "eth0", "addresses": ["10.0.0.2/24"], "isUp": true }
            ],
            "limits": {
                "maxDurationInSeconds": 1800,
                "maxPackets": 500,
                "maxFileSizeInMB": 25
            }
        }))
    );

    // 2. Packet capture completion writes private File (Node filename, trimmed tail, known endReason only)
    let capture_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "PacketCapture" ("_id", "projectId", "probeId", "name", "interfaceName", "status", "startedAt", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'Core Switch', 'eth0', 'Running', '2026-10-09T08:30:00Z'::timestamptz, 1, NOW(), NOW())"#,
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
    let whole_len = pcap.len();
    // Append a half-written second packet that must be cut off on storage.
    pcap.extend_from_slice(&[0u8; 8]);
    pcap.extend_from_slice(&10u32.to_le_bytes());
    pcap.extend_from_slice(&10u32.to_le_bytes());
    pcap.push(0xcc);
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
    let cap_row: (String, Option<String>, Option<i32>, Option<i32>, Option<Uuid>) = sqlx::query_as(
        r#"SELECT "status", "endReason", "packetCount", "fileSizeInBytes", "fileId" FROM "PacketCapture" WHERE "_id" = $1"#,
    )
    .bind(capture_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(cap_row.0, "Completed");
    assert_eq!(cap_row.1, None, "unknown endReason must not be stored");
    assert_eq!(cap_row.2, Some(1));
    assert_eq!(cap_row.3, Some(whole_len as i32));
    let stored_file_id = cap_row
        .4
        .ok_or("completed packet capture must store File")?;
    let stored_file: (String, Vec<u8>) =
        sqlx::query_as(r#"SELECT "name", "file" FROM "File" WHERE "_id" = $1"#)
            .bind(stored_file_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        stored_file.0,
        "packet-capture-edge-probe-eth0-2026-10-09T08-30-00Z.pcap"
    );
    assert_eq!(stored_file.1, &pcap[..whole_len]);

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
        ProbeIngestQueueConsumer::new(worker_deps, ProbeIngestQueueKind::HostTest);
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
           SET "updatedAt" = NOW() - INTERVAL '10 minutes'
           WHERE "_id" = $1"#,
    )
    .bind(exec_row.0)
    .execute(&pool)
    .await?;

    let log = ou_testkit::CapturedLog::default();
    let listening = log.listen();
    let requeued = run_job(
        &worker_deps,
        "Runbook:RequeueLostScheduledRuns",
        JobDeadline::none(),
    )
    .await?;
    drop(listening);
    assert!(requeued.records_processed >= 1);
    let mut said = log.lines();
    said.retain(|line| line.contains("run(s) of runbooks were queued again"));
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("; 0 failed, "), "{said:?}");
    assert!(said[0].ends_with(" operator_notice=true"), "{said:?}");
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
