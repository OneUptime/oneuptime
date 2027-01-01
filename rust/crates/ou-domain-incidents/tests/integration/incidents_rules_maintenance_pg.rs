//! Comprehensive live PostgreSQL regression tests for Epic #14394 Wave 4 Worker 4B:
//! - `#14418`: State change follow-ups (timelines, `miscDataProps` notes/rootCause, Incident
//!   Commander auto-assign, linked alerts sync & auto-resolve, monitor pause/release & status
//!   restoration, episode state cascading, episode AutoResolve & ResolveInactiveEpisodes with
//!   order-based custom states, cross-replica PG advisory lock concurrency).
//! - `#14419`: Label rules, owner rules (with resource inheritance), runbook rules, alert-to-incident
//!   rules (immediate, delayed wait, grouping), SLA rules (start, respond, resolve, recalculate,
//!   breach check, note reminders via `PgService`), reminder rules (schedule, order-based stop
//!   state, `reminderTarget`/`reminderMessage`), Node-parity grouping (criteria, DB waiting buffer
//!   via `groupingWaitKey`, disabled time window, `suppressAlertNotifications`, episode metadata),
//!   and `IncidentEpisodeMember`/`AlertEpisodeMember` hooks.
//! - `#14420`: Recurring `ScheduledMaintenanceTemplate` hooks & `ScheduleRecurringEvents` job,
//!   subscriber before-event reminders, and Ongoing/Ended monitor pause/resume.
//! - `#14407`: Canonical `AutoRemediationSuggestion.executionMode` (`'Suggest'`) and
//!   `RunnerJob.stepType` (`'Bash'`).

use crate::notification_methods_pg::{mail_service, Mailbox};
use chrono::{Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::metadata::find_table;
use ou_db_pg::testing::ToldWorkflows;
use ou_db_pg::{
    CreateBy, DbError, DeleteBy, InteractionProps, PgHookRegistry, PgRow, PgService,
    PgServiceConfig, PlanType, RecordingAuditEmitter, SqlxPgExecutor, UpdateBy, UserPermission,
    UserTenantAccessPermission, WorkflowRunAsAudit,
};
use ou_domain_incidents::hooks::{
    register_model_hooks, IncidentsHookDeps, STATE_CHANGED_BY_EPISODE,
};
use ou_domain_incidents::register_executors;
use ou_jobs::PgJobQueue;
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::notices_on_their_way;
use ou_workers::user_notifications::EVENT_INCIDENT_CREATED_OWNER;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

pub(crate) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub(crate) fn table(name: &str) -> TestResult<&'static ou_schema_ir::PgTableDescriptor> {
    find_table(name).ok_or_else(|| format!("missing table {name}").into())
}

pub(crate) fn obj(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

pub(crate) fn id_of(row: &PgRow) -> TestResult<Uuid> {
    let raw = row
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing _id on created row")?;
    Ok(Uuid::parse_str(raw)?)
}

/// The hooks of every crate that has some for the records these tests write.
pub(crate) fn all_hooks(pool: &PgPool) -> TestResult<PgHookRegistry> {
    let mut hooks = PgHookRegistry::new();
    let base_deps = ModelHookDeps::default().with_postgres(pool.clone());
    register_base_model_hooks(&mut hooks, &base_deps)?;
    let inc_deps = IncidentsHookDeps::new(false)
        .with_postgres(pool.clone())
        .with_encryption_secret("wave4-test-secret");
    register_model_hooks(&mut hooks, &inc_deps)?;
    ou_domain_core::monitor_status_hooks::register_monitor_status_hooks(
        &mut hooks,
        Arc::new(LocalCacheBackend::new(1_000)),
        ou_model_hooks::DashboardUrl::new(false, "localhost"),
    )?;
    Ok(hooks)
}

pub(crate) fn build_service(pool: &PgPool) -> TestResult<PgService> {
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: all_hooks(pool)?,
            encryption_secret: "wave4-test-secret".to_string(),
            ..PgServiceConfig::default()
        },
    ))
}

pub(crate) fn build_executor_deps(pool: &PgPool, service: PgService) -> ExecutorDeps {
    ExecutorDeps::new(
        pool.clone(),
        Arc::new(service),
        Arc::new(LocalCacheBackend::new(10_000)),
    )
}

pub(crate) async fn run_domain_job(deps: &ExecutorDeps, job_name: &str) -> TestResult<u64> {
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_workers::register_executors(&mut registry, deps);
    register_executors(&mut registry, deps);
    let spec = find_job_spec(job_name, false)
        .ok_or_else(|| format!("job {job_name} missing in catalog"))?;
    let ctx = WorkerJobContext::new(job_name, spec.queue, json!({}), JobDeadline::none());
    let res = registry.resolve(spec).execute(spec, &ctx).await?;
    notices_on_their_way::finish().await;
    Ok(res.records_processed)
}

/// The job that works out the next reminders once a reminder rule changed.
const WORK_OUT_NEXT_REMINDERS: &str = "ReminderRule:WorkOutNextReminders";

/// The changes of reminder rules a job waits for: the job's id, and what it is told.
pub(crate) async fn reminder_rule_changes(pool: &PgPool) -> TestResult<Vec<(i64, Value)>> {
    let waiting = sqlx::query_as(
        r#"SELECT "id", "payload" FROM "ou_jobs"
           WHERE "queue" = 'Worker' AND "status" = 'queued' AND "payload" ->> 'jobName' = $1
           ORDER BY "id""#,
    );
    let waiting = waiting.bind(WORK_OUT_NEXT_REMINDERS).fetch_all(pool);
    Ok(waiting.await?)
}

/// Runs the job for each change of a reminder rule that waits, as the worker does: how many there
/// were. One that fails goes on waiting for its next try.
pub(crate) async fn work_out_next_reminders(deps: &ExecutorDeps) -> TestResult<usize> {
    let mut registry = DomainExecutorRegistry::ported_only();
    register_executors(&mut registry, deps);
    let mut jobs = registry.extra_jobs().iter().copied();
    let spec = jobs
        .find(|spec| spec.name == WORK_OUT_NEXT_REMINDERS)
        .ok_or("the worker does not know the job")?;
    let waiting = reminder_rule_changes(&deps.pool).await?;
    for (id, payload) in &waiting {
        let ctx =
            WorkerJobContext::new(spec.name, spec.queue, payload.clone(), JobDeadline::none());
        registry.resolve(spec).execute(spec, &ctx).await?;
        sqlx::query(r#"DELETE FROM "ou_jobs" WHERE "id" = $1"#)
            .bind(id)
            .execute(&deps.pool)
            .await?;
    }
    Ok(waiting.len())
}

pub(crate) async fn ensure_ou_jobs_table(pool: &PgPool) -> TestResult {
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    Ok(())
}

#[allow(dead_code)]
pub(crate) struct SeededProject {
    pub(crate) project_id: Uuid,
    pub(crate) user_a: Uuid,
    pub(crate) user_b: Uuid,
    pub(crate) team_id: Uuid,
    pub(crate) inc_created: Uuid,
    pub(crate) inc_ack: Uuid,
    pub(crate) inc_investigating: Uuid,
    pub(crate) inc_resolved: Uuid,
    pub(crate) inc_closed: Uuid,
    pub(crate) alert_created: Uuid,
    pub(crate) alert_ack: Uuid,
    pub(crate) alert_resolved: Uuid,
    pub(crate) alert_closed: Uuid,
    pub(crate) maint_scheduled: Uuid,
    pub(crate) maint_ongoing: Uuid,
    pub(crate) maint_ended: Uuid,
    pub(crate) sev_high: Uuid,
    pub(crate) sev_low: Uuid,
    pub(crate) alert_sev_high: Uuid,
    pub(crate) alert_sev_low: Uuid,
    pub(crate) mon_status_op: Uuid,
    pub(crate) mon_status_down: Uuid,
    pub(crate) mon_status_maint: Uuid,
}

pub(crate) async fn seed_project(pool: &PgPool) -> TestResult<SeededProject> {
    let project_id = Uuid::new_v4();
    let user_a = Uuid::new_v4();
    let user_b = Uuid::new_v4();
    let team_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Wave4Proj', $2, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("w4-{}", project_id.simple()))
    .execute(pool)
    .await?;

    for (uid, email, name) in [
        (user_a, "alice@wave4.test", "Alice"),
        (user_b, "bob@wave4.test", "Bob"),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
        )
        .bind(uid)
        .bind(email)
        .bind(name)
        .bind(format!("u-{}", uid.simple()))
        .execute(pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'SRE', $3, NOW(), NOW())"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("t-{}", team_id.simple()))
    .execute(pool)
    .await?;

    for uid in [user_a, user_b] {
        sqlx::query(
            r#"INSERT INTO "TeamMember"
               ("_id", "version", "projectId", "teamId", "userId",
                "hasAcceptedInvitation", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, TRUE, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(uid)
        .execute(pool)
        .await?;
    }

    let inc_created = Uuid::new_v4();
    let inc_ack = Uuid::new_v4();
    let inc_investigating = Uuid::new_v4();
    let inc_resolved = Uuid::new_v4();
    let inc_closed = Uuid::new_v4();
    for (id, name, ord, c, a, r) in [
        (inc_created, "Created", 1i16, true, false, false),
        (inc_ack, "Acknowledged", 2, false, true, false),
        (inc_investigating, "Investigating", 3, false, false, false),
        (inc_resolved, "Resolved", 4, false, false, true),
        (inc_closed, "Closed", 5, false, false, false),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentState"
               ("_id", "version", "projectId", "name", "slug", "color", "order",
                "isCreatedState", "isAcknowledgedState", "isResolvedState",
                "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, '#ef4444', $5, $6, $7, $8, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("is-{}", id.simple()))
        .bind(ord)
        .bind(c)
        .bind(a)
        .bind(r)
        .execute(pool)
        .await?;
    }

    let alert_created = Uuid::new_v4();
    let alert_ack = Uuid::new_v4();
    let alert_resolved = Uuid::new_v4();
    let alert_closed = Uuid::new_v4();
    for (id, name, ord, c, a, r) in [
        (alert_created, "Triggered", 1i16, true, false, false),
        (alert_ack, "Acknowledged", 2, false, true, false),
        (alert_resolved, "Resolved", 3, false, false, true),
        (alert_closed, "Closed", 4, false, false, false),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertState"
               ("_id", "version", "projectId", "name", "color", "order",
                "isCreatedState", "isAcknowledgedState", "isResolvedState",
                "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, '#ef4444', $4, $5, $6, $7, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(ord)
        .bind(c)
        .bind(a)
        .bind(r)
        .execute(pool)
        .await?;
    }

    let maint_scheduled = Uuid::new_v4();
    let maint_ongoing = Uuid::new_v4();
    let maint_ended = Uuid::new_v4();
    for (id, name, ord, s, o, e) in [
        (maint_scheduled, "Scheduled", 1i16, true, false, false),
        (maint_ongoing, "Ongoing", 2, false, true, false),
        (maint_ended, "Ended", 3, false, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceState"
               ("_id", "version", "projectId", "name", "slug", "color", "order",
                "isScheduledState", "isOngoingState", "isEndedState", "isResolvedState",
                "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, '#3b82f6', $5, $6, $7, $8, FALSE, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("ms-{}", id.simple()))
        .bind(ord)
        .bind(s)
        .bind(o)
        .bind(e)
        .execute(pool)
        .await?;
    }

    let sev_high = Uuid::new_v4();
    let sev_low = Uuid::new_v4();
    for (id, name, ord) in [(sev_high, "Sev 1", 1i16), (sev_low, "Sev 3", 3i16)] {
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity"
               ("_id", "version", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, '#f97316', $5, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("isev-{}", id.simple()))
        .bind(ord)
        .execute(pool)
        .await?;
    }

    let alert_sev_high = Uuid::new_v4();
    let alert_sev_low = Uuid::new_v4();
    for (id, name, ord) in [
        (alert_sev_high, "Critical", 1i16),
        (alert_sev_low, "Warning", 3i16),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertSeverity"
               ("_id", "version", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, '#f97316', $5, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("asev-{}", id.simple()))
        .bind(ord)
        .execute(pool)
        .await?;
    }

    let mon_status_op = Uuid::new_v4();
    let mon_status_down = Uuid::new_v4();
    let mon_status_maint = Uuid::new_v4();
    for (id, name, prio, is_op) in [
        (mon_status_op, "Operational", 1i16, true),
        (mon_status_maint, "Maintenance", 2i16, false),
        (mon_status_down, "Down", 3i16, false),
    ] {
        sqlx::query(
            r#"INSERT INTO "MonitorStatus"
               ("_id", "version", "projectId", "name", "slug", "color", "priority",
                "isOperationalState", "isOfflineState", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, '#22c55e', $5, $6, FALSE, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("mst-{}", id.simple()))
        .bind(prio)
        .bind(is_op)
        .execute(pool)
        .await?;
    }

    Ok(SeededProject {
        project_id,
        user_a,
        user_b,
        team_id,
        inc_created,
        inc_ack,
        inc_investigating,
        inc_resolved,
        inc_closed,
        alert_created,
        alert_ack,
        alert_resolved,
        alert_closed,
        maint_scheduled,
        maint_ongoing,
        maint_ended,
        sev_high,
        sev_low,
        alert_sev_high,
        alert_sev_low,
        mon_status_op,
        mon_status_down,
        mon_status_maint,
    })
}

pub(crate) fn owner_props(user_id: Uuid, project_id: Uuid) -> InteractionProps {
    let mut props = InteractionProps::for_user(user_id.to_string(), Some(project_id.to_string()));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

pub(crate) async fn insert_monitor(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    status_id: Uuid,
) -> TestResult<Uuid> {
    let mon_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor"
           ("_id", "version", "projectId", "name", "slug", "monitorType",
            "currentMonitorStatusId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'Website', $5, NOW(), NOW())"#,
    )
    .bind(mon_id)
    .bind(project_id)
    .bind(name)
    .bind(format!("m-{}", mon_id.simple()))
    .bind(status_id)
    .execute(pool)
    .await?;
    Ok(mon_id)
}

pub(crate) async fn insert_label(pool: &PgPool, project_id: Uuid, name: &str) -> TestResult<Uuid> {
    let lbl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, '#6366f1', NOW(), NOW())"#,
    )
    .bind(lbl_id)
    .bind(project_id)
    .bind(name)
    .bind(format!("l-{}", lbl_id.simple()))
    .execute(pool)
    .await?;
    Ok(lbl_id)
}

/// The stack these tests run on: 2 MiB, a quarter of a server thread's (8 MiB). Their creates run
/// hooks that create more inside them, and every such create's futures must fit the stack a
/// worker has, or a server would overflow it where these tests do (#15108). In an unoptimized
/// build the deepest of them needed under 1.5 MiB on 2026-12-19.
const DEEP_HOOKS_STACK_BYTES: usize = 2 * 1024 * 1024;

/// Runs `test` to its end on a runtime of its own, on a thread of [`DEEP_HOOKS_STACK_BYTES`].
pub(crate) fn on_a_deep_stack<F>(test: fn() -> F) -> TestResult
where
    F: std::future::Future<Output = TestResult> + 'static,
{
    let joined = std::thread::Builder::new()
        .stack_size(DEEP_HOOKS_STACK_BYTES)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(test())
        })?
        .join();
    joined.map_err(|_| "the test's thread panicked")?
}

// ============================================================================
// #14418: Incident state change side effects, commander, SLA, monitors, alerts
// ============================================================================

#[test]
fn incident_state_change_side_effects_commander_sla_monitors_and_linked_alerts_pg() -> TestResult {
    on_a_deep_stack(incident_state_change_side_effects_commander_sla_monitors_and_linked_alerts)
}

async fn incident_state_change_side_effects_commander_sla_monitors_and_linked_alerts() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let pool = &pool;
    ensure_ou_jobs_table(pool).await?;
    let p = seed_project(pool).await?;
    let service = build_service(pool)?;

    // Enable linked-alert sync flags on the project.
    sqlx::query(
        r#"UPDATE "Project"
           SET "acknowledgeLinkedAlertsWhenIncidentAcknowledged" = TRUE,
               "resolveLinkedAlertsWhenIncidentResolved" = TRUE,
               "resolveIncidentWhenAllLinkedAlertsResolved" = TRUE
           WHERE "_id" = $1"#,
    )
    .bind(p.project_id)
    .execute(pool)
    .await?;

    // Seed primary IncidentRole (Incident Commander), Monitor, and IncidentSlaRule.
    let ic_role_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentRole"
           ("_id", "version", "projectId", "name", "slug", "color", "isPrimaryRole",
            "isDeleteable", "canAssignMultipleUsers", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Incident Commander', $3, '#8b5cf6', TRUE, FALSE, FALSE, NOW(), NOW())"#,
    )
    .bind(ic_role_id)
    .bind(p.project_id)
    .bind(format!("ic-{}", ic_role_id.simple()))
    .execute(pool)
    .await?;

    let sla_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSlaRule"
           ("_id", "version", "projectId", "name", "order", "isEnabled",
            "responseTimeInMinutes", "resolutionTimeInMinutes", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Default SLA', 1, TRUE, 30, 120, NOW(), NOW())"#,
    )
    .bind(sla_rule_id)
    .bind(p.project_id)
    .execute(pool)
    .await?;

    let mon_id = insert_monitor(pool, p.project_id, "Checkout API", p.mon_status_op).await?;

    // Create an alert first.
    let alert_row = service
        .create(
            table("Alert")?,
            obj(json!({
                "projectId": p.project_id,
                "title": "Checkout 5xx spike",
                "alertSeverityId": p.alert_sev_high,
                "monitorId": mon_id,
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?
        .record;
    let alert_id = id_of(&alert_row)?;

    // Declare manual Incident holding Monitor and linking Alert.
    let mut create_inc = CreateBy::new(
        obj(json!({
            "projectId": p.project_id,
            "title": "Checkout outage",
            "incidentSeverityId": p.sev_high,
            "monitors": [{ "_id": mon_id }],
            "changeMonitorStatusToId": p.mon_status_down,
            "pauseMonitoring": true,
            "isCreatedAutomatically": false,
        })),
        InteractionProps::root(),
    );
    create_inc
        .misc_data_props
        .insert("alertIdsToLink".to_string(), json!([alert_id]));
    let inc_row = service
        .create_with(table("Incident")?, create_inc)
        .await?
        .record;
    let inc_id = id_of(&inc_row)?;

    // Verify monitor paused + status moved to Down + timeline recorded.
    let (paused, cur_mon_status): (bool, Option<Uuid>) = sqlx::query_as(
        r#"SELECT COALESCE("disableActiveMonitoringBecauseOfManualIncident", FALSE),
                  "currentMonitorStatusId"
           FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(mon_id)
    .fetch_one(pool)
    .await?;
    assert!(paused, "manual incident must pause active monitoring");
    assert_eq!(cur_mon_status, Some(p.mon_status_down));

    // Verify SLA started automatically and linkedAlertCount = 1.
    let sla_status: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "IncidentSla" WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(inc_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(sla_status, "On Track");

    let linked_count: i32 = sqlx::query_scalar(
        r#"SELECT COALESCE("linkedAlertCount", 0)::int FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(inc_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(linked_count, 1);

    // Move Incident to Acknowledged as user_a with miscDataProps side effects.
    let user_props = owner_props(p.user_a, p.project_id);
    let mut ack_tl = CreateBy::new(
        obj(json!({
            "projectId": p.project_id,
            "incidentId": inc_id,
            "incidentStateId": p.inc_ack,
        })),
        user_props.clone(),
    );
    ack_tl.misc_data_props.insert(
        "privateNote".to_string(),
        json!("Investigating payment gateway logs"),
    );
    ack_tl.misc_data_props.insert(
        "publicNote".to_string(),
        json!("We have identified elevated error rates on Checkout."),
    );
    ack_tl.misc_data_props.insert(
        "writtenRootCause".to_string(),
        json!("Upstream payment timeout"),
    );
    service
        .create_with(table("IncidentStateTimeline")?, ack_tl)
        .await?;

    // Verify side effects applied: rootCause, internal note, public note.
    let root_cause: Option<String> =
        sqlx::query_scalar(r#"SELECT "rootCause" FROM "Incident" WHERE "_id" = $1"#)
            .bind(inc_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(root_cause.as_deref(), Some("Upstream payment timeout"));

    let priv_notes: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentInternalNote" WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(inc_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(priv_notes, 1);

    let pub_notes: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentPublicNote" WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(inc_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(pub_notes, 1);

    // Verify Incident Commander auto-assigned to user_a.
    let ic_user: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "userId" FROM "IncidentMember"
           WHERE "incidentId" = $1 AND "incidentRoleId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(inc_id)
    .bind(ic_role_id)
    .fetch_optional(pool)
    .await?;
    assert_eq!(ic_user, Some(p.user_a));

    // Verify linked Alert cascaded to Acknowledged & SLA marked responded.
    ou_domain_incidents::on_their_way::finish().await;
    let alert_state: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "currentAlertStateId" FROM "Alert" WHERE "_id" = $1"#)
            .bind(alert_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(alert_state, Some(p.alert_ack));

    let responded_at: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "respondedAt" FROM "IncidentSla" WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(inc_id)
    .fetch_one(pool)
    .await?;
    assert!(responded_at.is_some());

    // Resolve Incident -> releases monitor back to Operational, resolves linked alert, marks SLA Met.
    service
        .create(
            table("IncidentStateTimeline")?,
            obj(json!({
                "projectId": p.project_id,
                "incidentId": inc_id,
                "incidentStateId": p.inc_resolved,
            })),
            &user_props,
            Vec::new(),
        )
        .await?;

    let (paused_after, status_after): (bool, Option<Uuid>) = sqlx::query_as(
        r#"SELECT COALESCE("disableActiveMonitoringBecauseOfManualIncident", FALSE),
                  "currentMonitorStatusId"
           FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(mon_id)
    .fetch_one(pool)
    .await?;
    assert!(!paused_after, "resolving incident must unpause monitor");
    assert_eq!(status_after, Some(p.mon_status_op));

    let holds: bool = sqlx::query_scalar(
        r#"SELECT COALESCE("holdsMonitors", FALSE) FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(inc_id)
    .fetch_one(pool)
    .await?;
    assert!(!holds);

    ou_domain_incidents::on_their_way::finish().await;
    let alert_state_after: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "currentAlertStateId" FROM "Alert" WHERE "_id" = $1"#)
            .bind(alert_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(alert_state_after, Some(p.alert_resolved));

    let sla_final: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "IncidentSla" WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(inc_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(sla_final, "Met");

    Ok(())
}

// ============================================================================
// #14418: Alert resolve auto-resolves linked Incident
// ============================================================================

#[test]
fn alert_resolve_auto_resolves_linked_incident_pg() -> TestResult {
    on_a_deep_stack(alert_resolve_auto_resolves_linked_incident)
}

async fn alert_resolve_auto_resolves_linked_incident() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let pool = &pool;
    ensure_ou_jobs_table(pool).await?;
    let p = seed_project(pool).await?;
    let service = build_service(pool)?;

    sqlx::query(
        r#"UPDATE "Project" SET "resolveIncidentWhenAllLinkedAlertsResolved" = TRUE WHERE "_id" = $1"#,
    )
    .bind(p.project_id)
    .execute(pool)
    .await?;

    let inc = service
        .create(
            table("Incident")?,
            obj(json!({ "projectId": p.project_id, "title": "DB slow", "incidentSeverityId": p.sev_low })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?
        .record;
    let inc_id = id_of(&inc)?;

    let mut alert_ids = Vec::new();
    for title in ["Replica lag 1", "Replica lag 2"] {
        let a = service
            .create(
                table("Alert")?,
                obj(json!({ "projectId": p.project_id, "title": title, "alertSeverityId": p.alert_sev_low })),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?
            .record;
        let aid = id_of(&a)?;
        service
            .create(
                table("IncidentAlert")?,
                obj(json!({ "projectId": p.project_id, "incidentId": inc_id, "alertId": aid })),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        alert_ids.push(aid);
    }

    let linked: i32 = sqlx::query_scalar(
        r#"SELECT COALESCE("linkedAlertCount", 0)::int FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(inc_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(linked, 2);

    // Resolve first alert -> incident still open.
    service
        .create(
            table("AlertStateTimeline")?,
            obj(json!({ "projectId": p.project_id, "alertId": alert_ids[0], "alertStateId": p.alert_resolved })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let inc_state_mid: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "currentIncidentStateId" FROM "Incident" WHERE "_id" = $1"#)
            .bind(inc_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(inc_state_mid, Some(p.inc_created));

    // Resolve second alert -> incident auto-resolves!
    service
        .create(
            table("AlertStateTimeline")?,
            obj(json!({ "projectId": p.project_id, "alertId": alert_ids[1], "alertStateId": p.alert_resolved })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let inc_state_end: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "currentIncidentStateId" FROM "Incident" WHERE "_id" = $1"#)
            .bind(inc_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(inc_state_end, Some(p.inc_resolved));

    Ok(())
}

// ============================================================================
// #14418: Episode cascade, custom-state AutoResolve & ResolveInactiveEpisodes
// ============================================================================

#[test]
fn episode_cascade_auto_resolve_custom_states_and_inactivity_pg() -> TestResult {
    on_a_deep_stack(episode_cascade_auto_resolve_custom_states_and_inactivity)
}

async fn episode_cascade_auto_resolve_custom_states_and_inactivity() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let pool = &pool;
    ensure_ou_jobs_table(pool).await?;
    let p = seed_project(pool).await?;
    let service = build_service(pool)?;

    // 1. Episode state cascade: never moves a higher-order member backwards.
    let ep_row = service
        .create(
            table("IncidentEpisode")?,
            obj(json!({
                "projectId": p.project_id,
                "title": "Regional outage",
                "isVisibleOnStatusPage": true,
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?
        .record;
    let ep_id = id_of(&ep_row)?;

    let inc1_id = id_of(
        &service
            .create(
                table("Incident")?,
                obj(json!({ "projectId": p.project_id, "title": "Service A", "incidentSeverityId": p.sev_high })),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?
            .record,
    )?;
    let inc2_id = id_of(
        &service
            .create(
                table("Incident")?,
                obj(json!({
                    "projectId": p.project_id,
                    "title": "Service B",
                    "incidentSeverityId": p.sev_low,
                    "currentIncidentStateId": p.inc_investigating,
                })),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?
            .record,
    )?;

    for iid in [inc1_id, inc2_id] {
        service
            .create(
                table("IncidentEpisodeMember")?,
                obj(json!({ "projectId": p.project_id, "incidentEpisodeId": ep_id, "incidentId": iid })),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
    }

    // Move episode to Acknowledged -> inc1 moves to Acknowledged, inc2 stays Investigating!
    service
        .create(
            table("IncidentEpisodeStateTimeline")?,
            obj(json!({
                "projectId": p.project_id,
                "incidentEpisodeId": ep_id,
                "incidentStateId": p.inc_ack,
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;

    let inc1_state: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "currentIncidentStateId" FROM "Incident" WHERE "_id" = $1"#)
            .bind(inc1_id)
            .fetch_one(pool)
            .await?;
    let inc2_state: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "currentIncidentStateId" FROM "Incident" WHERE "_id" = $1"#)
            .bind(inc2_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(inc1_state, Some(p.inc_ack));
    assert_eq!(inc2_state, Some(p.inc_investigating));

    let inc1_rc: Option<String> = sqlx::query_scalar(
        r#"SELECT "rootCause" FROM "IncidentStateTimeline"
           WHERE "incidentId" = $1 AND "incidentStateId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(inc1_id)
    .bind(p.inc_ack)
    .fetch_one(pool)
    .await?;
    assert_eq!(inc1_rc.as_deref(), Some(STATE_CHANGED_BY_EPISODE));

    // 2. AlertEpisode:AutoResolve recognizes custom "Closed" state (order > Resolved).
    let aep_id = id_of(
        &service
            .create(
                table("AlertEpisode")?,
                obj(json!({ "projectId": p.project_id, "title": "CPU burst" })),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?
            .record,
    )?;
    let a1_id = id_of(
        &service
            .create(
                table("Alert")?,
                obj(json!({ "projectId": p.project_id, "title": "CPU high", "alertSeverityId": p.alert_sev_low })),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?
            .record,
    )?;
    service
        .create(
            table("AlertEpisodeMember")?,
            obj(json!({ "projectId": p.project_id, "alertEpisodeId": aep_id, "alertId": a1_id })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    service
        .create(
            table("AlertStateTimeline")?,
            obj(json!({ "projectId": p.project_id, "alertId": a1_id, "alertStateId": p.alert_closed })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;

    let deps = build_executor_deps(pool, build_service(pool)?);
    let resolved_count = run_domain_job(&deps, "AlertEpisode:AutoResolve").await?;
    assert_eq!(resolved_count, 1);

    let (aep_state, aep_resolved_at): (Option<Uuid>, Option<chrono::DateTime<Utc>>) =
        sqlx::query_as(
            r#"SELECT "currentAlertStateId", "resolvedAt" FROM "AlertEpisode" WHERE "_id" = $1"#,
        )
        .bind(aep_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(aep_state, Some(p.alert_resolved));
    assert!(aep_resolved_at.is_some());

    // 3. IncidentEpisode:ResolveInactiveEpisodes resolves via hooks & notifies status page.
    let rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentGroupingRule"
           ("_id", "version", "projectId", "name", "priority", "isEnabled",
            "enableInactivityTimeout", "inactivityTimeoutMinutes", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Inactivity Rule', 1, TRUE, TRUE, 10, NOW(), NOW())"#,
    )
    .bind(rule_id)
    .bind(p.project_id)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"UPDATE "IncidentEpisode"
           SET "incidentGroupingRuleId" = $2,
               "lastIncidentAddedAt" = NOW() - INTERVAL '30 minutes'
           WHERE "_id" = $1"#,
    )
    .bind(ep_id)
    .bind(rule_id)
    .execute(pool)
    .await?;

    let inactive_resolved =
        run_domain_job(&deps, "IncidentEpisode:ResolveInactiveEpisodes").await?;
    assert_eq!(inactive_resolved, 1);

    // Episode resolved, subscriber notification marked Pending, AND members cascaded to Resolved!
    let (ep_state_after, notify_sp, sub_status): (Option<Uuid>, bool, Option<String>) =
        sqlx::query_as(
            r#"SELECT ep."currentIncidentStateId",
                      COALESCE(tl."shouldStatusPageSubscribersBeNotified", FALSE),
                      tl."subscriberNotificationStatus"
               FROM "IncidentEpisode" ep
               JOIN "IncidentEpisodeStateTimeline" tl
                 ON tl."incidentEpisodeId" = ep."_id"
                AND tl."incidentStateId" = $2
                AND tl."deletedAt" IS NULL
               WHERE ep."_id" = $1"#,
        )
        .bind(ep_id)
        .bind(p.inc_resolved)
        .fetch_one(pool)
        .await?;
    assert_eq!(ep_state_after, Some(p.inc_resolved));
    assert!(notify_sp);
    assert_eq!(sub_status.as_deref(), Some("Pending"));

    let inc2_after: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "currentIncidentStateId" FROM "Incident" WHERE "_id" = $1"#)
            .bind(inc2_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(inc2_after, Some(p.inc_resolved));

    Ok(())
}

/// An episode's first state is part of the message about the episode itself. A state that
/// OneUptime changes is left to the job that tells subscribers, which says why it sends nothing.
#[test]
fn a_state_of_an_episode_says_why_subscribers_are_not_told_pg() -> TestResult {
    on_a_deep_stack(a_state_of_an_episode_says_why_subscribers_are_not_told)
}

async fn a_state_of_an_episode_says_why_subscribers_are_not_told() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let pool = &pool;
    ensure_ou_jobs_table(pool).await?;
    let p = seed_project(pool).await?;
    let service = build_service(pool)?;
    let root = InteractionProps::root();
    let create = |name: &'static str, row: Value| {
        let (service, root) = (&service, &root);
        async move {
            let row = service.create(table(name)?, obj(row), root, Vec::new());
            id_of(&row.await?.record)
        }
    };
    // Hidden from status pages, as an episode is unless somebody shows it.
    let episode = json!({ "projectId": p.project_id, "title": "Regional outage" });
    let episode = create("IncidentEpisode", episode).await?;
    let left_out_by_a_person = json!({
        "projectId": p.project_id,
        "incidentEpisodeId": episode,
        "incidentStateId": p.inc_ack,
        "shouldStatusPageSubscribersBeNotified": false,
    });
    create("IncidentEpisodeStateTimeline", left_out_by_a_person).await?;

    let rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentGroupingRule"
           ("_id", "version", "projectId", "name", "priority", "isEnabled",
            "enableInactivityTimeout", "inactivityTimeoutMinutes")
           VALUES ($1, 1, $2, 'Inactivity Rule', 1, TRUE, TRUE, 10)"#,
    )
    .bind(rule)
    .bind(p.project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"UPDATE "IncidentEpisode"
           SET "incidentGroupingRuleId" = $2,
               "lastIncidentAddedAt" = NOW() - INTERVAL '30 minutes'
           WHERE "_id" = $1"#,
    )
    .bind(episode)
    .bind(rule)
    .execute(pool)
    .await?;
    let deps = build_executor_deps(pool, build_service(pool)?);
    let resolved = run_domain_job(&deps, "IncidentEpisode:ResolveInactiveEpisodes").await?;
    assert_eq!(resolved, 1);

    let states: Vec<(Uuid, bool, String, Option<String>)> = sqlx::query_as(
        r#"SELECT "incidentStateId", "shouldStatusPageSubscribersBeNotified",
                  "subscriberNotificationStatus"::text, "subscriberNotificationStatusMessage"
           FROM "IncidentEpisodeStateTimeline"
           WHERE "incidentEpisodeId" = $1
           ORDER BY "startsAt", "createdAt""#,
    )
    .bind(episode)
    .fetch_all(pool)
    .await?;
    let skipped = |state: Uuid, why: &str| (state, false, "Skipped".to_string(), Some(why.into()));
    let expected = vec![
        skipped(
            p.inc_created,
            "The episode's first state is part of its created notification, so it is not sent to subscribers on its own.",
        ),
        skipped(
            p.inc_ack,
            "Notifications skipped as subscribers are not to be notified for this incident episode state change.",
        ),
        (p.inc_resolved, true, "Pending".to_string(), None),
    ];
    assert_eq!(states, expected);
    Ok(())
}

// ============================================================================
// #14418: Cross-replica PG advisory lock concurrency test
// ============================================================================

#[test]
fn concurrent_state_transitions_across_two_pools_leave_one_open_row_pg() -> TestResult {
    on_a_deep_stack(concurrent_state_transitions_across_two_pools_leave_one_open_row)
}

async fn concurrent_state_transitions_across_two_pools_leave_one_open_row() -> TestResult {
    let Some((db, pool_a)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    // Open a second independent connection pool to simulate a second replica.
    let pool_b = db.connect().await?;

    ensure_ou_jobs_table(&pool_a).await?;
    let p = seed_project(&pool_a).await?;
    let svc_a = build_service(&pool_a)?;
    let svc_b = build_service(&pool_b)?;

    let inc_id = id_of(
        &svc_a
            .create(
                table("Incident")?,
                obj(json!({ "projectId": p.project_id, "title": "Race test", "incidentSeverityId": p.sev_high })),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?
            .record,
    )?;

    let tl_table = table("IncidentStateTimeline")?;
    let t1 = Utc::now() + Duration::milliseconds(100);
    let t2 = Utc::now() + Duration::milliseconds(200);
    let root_a = InteractionProps::root();
    let root_b = InteractionProps::root();
    let f1 = svc_a.create(
        tl_table,
        obj(json!({
            "projectId": p.project_id,
            "incidentId": inc_id,
            "incidentStateId": p.inc_ack,
            "startsAt": t1.to_rfc3339(),
        })),
        &root_a,
        Vec::new(),
    );
    let f2 = svc_b.create(
        tl_table,
        obj(json!({
            "projectId": p.project_id,
            "incidentId": inc_id,
            "incidentStateId": p.inc_resolved,
            "startsAt": t2.to_rfc3339(),
        })),
        &root_b,
        Vec::new(),
    );
    let (r1, r2) = tokio::join!(f1, f2);
    r1?;
    r2?;

    // Strictly ONE timeline row may remain open (`endsAt IS NULL`), matching `currentIncidentStateId`.
    let open_rows: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "incidentStateId"
           FROM "IncidentStateTimeline"
           WHERE "incidentId" = $1 AND "endsAt" IS NULL AND "deletedAt" IS NULL"#,
    )
    .bind(inc_id)
    .fetch_all(&pool_a)
    .await?;
    assert_eq!(
        open_rows.len(),
        1,
        "expected strictly one open timeline row"
    );

    let cur_state: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "currentIncidentStateId" FROM "Incident" WHERE "_id" = $1"#)
            .bind(inc_id)
            .fetch_one(&pool_a)
            .await?;
    assert_eq!(cur_state, Some(open_rows[0]));

    pool_b.close().await;
    Ok(())
}

// ============================================================================
// #14419: Label, Owner, Runbook rules + resource inheritance
// ============================================================================

#[test]
fn label_owner_and_runbook_rules_execute_with_inheritance_pg() -> TestResult {
    on_a_deep_stack(label_owner_and_runbook_rules_execute_with_inheritance)
}

async fn label_owner_and_runbook_rules_execute_with_inheritance() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let pool = &pool;
    ensure_ou_jobs_table(pool).await?;
    let p = seed_project(pool).await?;
    let service = build_service(pool)?;

    let mon_id = insert_monitor(pool, p.project_id, "Payments DB", p.mon_status_op).await?;
    let mon_lbl = insert_label(pool, p.project_id, "tier-0").await?;
    let rule_lbl = insert_label(pool, p.project_id, "auto-triaged").await?;

    // Attach label and owner to Monitor.
    sqlx::query(r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2)"#)
        .bind(mon_id)
        .bind(mon_lbl)
        .execute(pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorOwnerUser"
           ("_id", "version", "projectId", "monitorId", "userId", "isOwnerNotified",
            "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, TRUE, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(p.project_id)
    .bind(mon_id)
    .bind(p.user_b)
    .execute(pool)
    .await?;

    // IncidentLabelRule: inherit from monitors + add `rule_lbl`.
    let lbl_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentLabelRule"
           ("_id", "version", "projectId", "name", "isEnabled",
            "incidentTitlePattern", "inheritLabelsFromMonitors", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Payments Labels', TRUE, 'Payments.*', TRUE, NOW(), NOW())"#,
    )
    .bind(lbl_rule_id)
    .bind(p.project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentLabelRuleLabelToAdd" ("incidentLabelRuleId", "labelId")
           VALUES ($1, $2)"#,
    )
    .bind(lbl_rule_id)
    .bind(rule_lbl)
    .execute(pool)
    .await?;

    // IncidentOwnerRule: inherit from monitors + add SRE team.
    let own_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerRule"
           ("_id", "version", "projectId", "name", "isEnabled",
            "incidentTitlePattern", "inheritOwnersFromMonitors", "notifyOwners",
            "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Payments Owners', TRUE, 'Payments.*', TRUE, TRUE, NOW(), NOW())"#,
    )
    .bind(own_rule_id)
    .bind(p.project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerRuleOwnerTeam" ("incidentOwnerRuleId", "teamId")
           VALUES ($1, $2)"#,
    )
    .bind(own_rule_id)
    .bind(p.team_id)
    .execute(pool)
    .await?;

    // Runbook + RunbookRule matching Incident.
    let runbook_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runbook"
           ("_id", "version", "projectId", "name", "slug", "isEnabled", "steps", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Restart Payments', $3, TRUE,
                   '[{"id":"s1","type":"Manual","title":"Restart"}]'::jsonb, NOW(), NOW())"#,
    )
    .bind(runbook_id)
    .bind(p.project_id)
    .bind(format!("rb-{}", runbook_id.simple()))
    .execute(pool)
    .await?;

    let rb_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "RunbookRule"
           ("_id", "version", "projectId", "name", "isEnabled", "triggerEntityType",
            "titlePattern", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Auto Restart', TRUE, 'Incident', 'Payments.*', NOW(), NOW())"#,
    )
    .bind(rb_rule_id)
    .bind(p.project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "RunbookRuleRunbook" ("runbookRuleId", "runbookId") VALUES ($1, $2)"#,
    )
    .bind(rb_rule_id)
    .bind(runbook_id)
    .execute(pool)
    .await?;

    let inc_id = id_of(
        &service
            .create(
                table("Incident")?,
                obj(json!({
                    "projectId": p.project_id,
                    "title": "Payments latency degraded",
                    "incidentSeverityId": p.sev_high,
                    "monitors": [{ "_id": mon_id }],
                })),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?
            .record,
    )?;

    // Check labels: BOTH `mon_lbl` (inherited) and `rule_lbl` (explicit) attached.
    let inc_labels: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "labelId" FROM "IncidentLabel" WHERE "incidentId" = $1"#)
            .bind(inc_id)
            .fetch_all(pool)
            .await?;
    assert!(
        inc_labels.contains(&mon_lbl),
        "missing inherited monitor label"
    );
    assert!(
        inc_labels.contains(&rule_lbl),
        "missing explicit rule label"
    );

    // Check owners: `user_b` (inherited from monitor) + `team_id` (explicit from owner rule).
    let inc_users: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "userId" FROM "IncidentOwnerUser" WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(inc_id)
    .fetch_all(pool)
    .await?;
    assert!(inc_users.contains(&p.user_b));

    let inc_teams: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "teamId" FROM "IncidentOwnerTeam" WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(inc_id)
    .fetch_all(pool)
    .await?;
    assert!(inc_teams.contains(&p.team_id));

    // Check RunbookExecution + ou_jobs queue row.
    let rb_exec_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "RunbookExecution"
           WHERE "incidentId" = $1 AND "runbookId" = $2
             AND "status" = 'Scheduled' AND "triggerType" = 'Rule'"#,
    )
    .bind(inc_id)
    .bind(runbook_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(rb_exec_count, 1);

    let queued_rb_jobs: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ou_jobs"
           WHERE "queue" = 'Runbook'
             AND "status" = 'queued'
             AND "payload"->>'jobName' = 'Runbook:Execute'"#,
    )
    .fetch_one(pool)
    .await?;
    assert_eq!(queued_rb_jobs, 1);

    Ok(())
}

// ============================================================================
// Privacy rules hide a new incident or alert before anything is said of it
// ============================================================================

/// A new incident or alert that one of the project's enabled privacy rules matches is private at
/// once - read only by its owners, Project Admins and Project Owners - and its feed names the
/// rule (`IncidentPrivacyRuleEngineService`, `AlertPrivacyRuleEngineService`). Others stay
/// public, and a disabled rule hides nothing.
#[tokio::test]
async fn privacy_rules_make_new_incidents_and_alerts_private_pg() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let pool = &pool;
    ensure_ou_jobs_table(pool).await?;
    let p = seed_project(pool).await?;
    let service = build_service(pool)?;

    for (table_name, rule_name, title_column, is_enabled) in [
        (
            "IncidentPrivacyRule",
            "Payroll stays private",
            "incidentTitlePattern",
            true,
        ),
        (
            "IncidentPrivacyRule",
            "Switched off",
            "incidentTitlePattern",
            false,
        ),
        (
            "AlertPrivacyRule",
            "Payroll alerts",
            "alertTitlePattern",
            true,
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table_name}"
               ("_id", "version", "projectId", "name", "isEnabled", "{title_column}",
                "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, NOW(), NOW())"#
        )))
        .bind(Uuid::new_v4())
        .bind(p.project_id)
        .bind(rule_name)
        .bind(is_enabled)
        .bind(if is_enabled { "Payroll.*" } else { ".*" })
        .execute(pool)
        .await?;
    }

    let mut made = Vec::new();
    for (title, record_table) in [
        ("Payroll export failed", "Incident"),
        ("Disk almost full", "Incident"),
        ("Payroll batch is late", "Alert"),
        ("CPU high", "Alert"),
    ] {
        let mut data = json!({ "projectId": p.project_id, "title": title });
        if record_table == "Incident" {
            data["incidentSeverityId"] = json!(p.sev_high);
        } else {
            data["alertSeverityId"] = json!(p.alert_sev_high);
        }
        let record = service
            .create(
                table(record_table)?,
                obj(data),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?
            .record;
        made.push((title, record_table, id_of(&record)?, record));
    }

    for (title, record_table, id, answered) in &made {
        let expected = title.starts_with("Payroll");
        let stored: Option<bool> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "isPrivate" FROM "{record_table}" WHERE "_id" = $1"#
        )))
        .bind(id)
        .fetch_one(pool)
        .await?;
        assert_eq!(stored.unwrap_or(false), expected, "{title}");
        if expected {
            assert_eq!(answered.get("isPrivate"), Some(&json!(true)), "{title}");
        }
        let feed_table = format!("{record_table}Feed");
        let feed_fk = if *record_table == "Incident" {
            "incidentId"
        } else {
            "alertId"
        };
        let event_column = if *record_table == "Incident" {
            "incidentFeedEventType"
        } else {
            "alertFeedEventType"
        };
        let lines: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "feedInfoInMarkdown" FROM "{feed_table}"
               WHERE "{feed_fk}" = $1 AND "{event_column}" = 'PrivacyRuleExecuted'"#
        )))
        .bind(id)
        .fetch_all(pool)
        .await?;
        if expected {
            assert_eq!(lines.len(), 1, "{title}: {lines:?}");
            let rule = if *record_table == "Incident" {
                "Incident Privacy Rule executed:** **Payroll stays private**"
            } else {
                "Alert Privacy Rule executed:** **Payroll alerts**"
            };
            assert!(lines[0].contains(rule), "{title}: {}", lines[0]);
            assert!(lines[0].contains("marked **private**"), "{}", lines[0]);
        } else {
            assert!(lines.is_empty(), "{title}: {lines:?}");
        }
    }
    Ok(())
}

/// What a privacy rule makes private is on no status page and tells no subscriber, as what somebody
/// creates private is. It is on none either once somebody makes it public.
#[tokio::test]
async fn what_a_privacy_rule_hides_is_on_no_status_page_once_it_is_public_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool;
    ensure_ou_jobs_table(pool).await?;
    let p = seed_project(pool).await?;
    let service = build_service(pool)?;
    let root = InteractionProps::root();

    for (record, title_pattern, tells, told) in [
        (
            "Incident",
            "incidentTitlePattern",
            "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated",
            "subscriberNotificationStatusOnIncidentCreated",
        ),
        (
            "IncidentEpisode",
            "episodeTitlePattern",
            "shouldStatusPageSubscribersBeNotifiedOnEpisodeCreated",
            "subscriberNotificationStatusOnEpisodeCreated",
        ),
    ] {
        let rule = obj(json!({
            "projectId": p.project_id,
            "name": "Payroll stays private",
            "isEnabled": true,
            title_pattern: "Payroll.*",
        }));
        let rules = table(&format!("{record}PrivacyRule"))?;
        service.create(rules, rule, &root, Vec::new()).await?;

        let seen = format!(
            r#"SELECT "isPrivate", "isVisibleOnStatusPage", "{tells}", "{told}",
                      "subscriberNotificationStatusMessage"
               FROM "{record}" WHERE "_id" = $1"#
        );
        type Seen = (bool, bool, bool, String, Option<String>);
        let mut made = Vec::new();
        for (title, is_private) in [
            ("Payroll export failed", false),
            ("Somebody was let go", true),
            ("Disk almost full", false),
        ] {
            let data = obj(json!({
                "projectId": p.project_id,
                "title": title,
                "incidentSeverityId": p.sev_high,
                "isPrivate": is_private,
                "isVisibleOnStatusPage": true,
                tells: true,
            }));
            let created = service
                .create(table(record)?, data, &root, Vec::new())
                .await?
                .record;
            let id = id_of(&created)?;
            let written: Seen = sqlx::query_as(sqlx::AssertSqlSafe(seen.as_str()))
                .bind(id)
                .fetch_one(pool)
                .await?;
            let answered = created.get("isVisibleOnStatusPage");
            assert_eq!(answered, Some(&json!(written.1)), "{record}: {title}");
            made.push((id, written));
        }
        let [(by_rule, hidden), (_, by_somebody), (_, shown)] = made.as_slice() else {
            return Err("three of each".into());
        };
        assert_eq!(hidden, by_somebody, "{record}");
        let (is_private, is_shown, tells_subscribers, status, _) = hidden;
        assert_eq!(
            (*is_private, *is_shown, *tells_subscribers, status.as_str()),
            (true, false, false, "Skipped"),
            "{record}"
        );
        let pending = (false, true, true, "Pending".to_string(), None);
        assert_eq!(*shown, pending, "{record}");

        let changed = service.update_one_by(
            table(record)?,
            obj(json!({ "_id": by_rule })),
            obj(json!({ "isPrivate": false })),
            &root,
        );
        changed.await?;
        let (is_private, is_shown, ..): Seen = sqlx::query_as(sqlx::AssertSqlSafe(seen.as_str()))
            .bind(by_rule)
            .fetch_one(pool)
            .await?;
        assert_eq!((is_private, is_shown), (false, false), "{record}");
    }
    Ok(())
}

// ============================================================================
// #14419: AlertIncidentRule immediate, grouping, and delayed wait
// ============================================================================

#[test]
fn alert_to_incident_rules_immediate_grouping_and_wait_pg() -> TestResult {
    on_a_deep_stack(alert_to_incident_rules_immediate_grouping_and_wait)
}

async fn alert_to_incident_rules_immediate_grouping_and_wait() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let pool = &pool;
    ensure_ou_jobs_table(pool).await?;
    let p = seed_project(pool).await?;
    let service = build_service(pool)?;
    let mon_a = insert_monitor(pool, p.project_id, "Ingress", p.mon_status_op).await?;
    let mon_b = insert_monitor(pool, p.project_id, "Worker", p.mon_status_op).await?;

    // Rule 1: immediate declare + group by monitor for "Ingress" alerts.
    let rule_imm = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertIncidentRule"
           ("_id", "version", "projectId", "name", "order", "isEnabled",
            "alertTitlePattern", "incidentSeverityId", "declareAfterInMinutes",
            "groupAlertsIntoExistingIncident", "groupByMonitor", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Ingress Escalate', 1, TRUE, 'Ingress.*', $3, 0, TRUE, TRUE, NOW(), NOW())"#,
    )
    .bind(rule_imm)
    .bind(p.project_id)
    .bind(p.sev_high)
    .execute(pool)
    .await?;

    // Rule 2: 5-minute wait for "Worker" alerts.
    let rule_wait = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertIncidentRule"
           ("_id", "version", "projectId", "name", "order", "isEnabled",
            "alertTitlePattern", "incidentSeverityId", "declareAfterInMinutes",
            "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Worker Delayed', 2, TRUE, 'Worker.*', $3, 5, NOW(), NOW())"#,
    )
    .bind(rule_wait)
    .bind(p.project_id)
    .bind(p.sev_low)
    .execute(pool)
    .await?;

    // Alert 1 & Alert 2 on Ingress -> declare ONE incident and group both alerts into it!
    for title in ["Ingress 502 spike #1", "Ingress 502 spike #2"] {
        service
            .create(
                table("Alert")?,
                obj(json!({
                    "projectId": p.project_id,
                    "title": title,
                    "monitorId": mon_a,
                    "alertSeverityId": p.alert_sev_high,
                })),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
    }

    let ingress_incidents: Vec<(Uuid, i32)> = sqlx::query_as(
        r#"SELECT "_id", COALESCE("linkedAlertCount", 0)::int
           FROM "Incident"
           WHERE "projectId" = $1 AND "alertIncidentRuleId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(p.project_id)
    .bind(rule_imm)
    .fetch_all(pool)
    .await?;
    assert_eq!(ingress_incidents.len(), 1);
    assert_eq!(ingress_incidents[0].1, 2);

    // Alert 3 on Worker -> waits (nextIncidentRuleCheckAt set, no incident yet).
    let a3_id = id_of(
        &service
            .create(
                table("Alert")?,
                obj(json!({
                    "projectId": p.project_id,
                    "title": "Worker queue backed up",
                    "monitorId": mon_b,
                    "alertSeverityId": p.alert_sev_low,
                })),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?
            .record,
    )?;

    let check_at: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "nextIncidentRuleCheckAt" FROM "Alert" WHERE "_id" = $1"#)
            .bind(a3_id)
            .fetch_one(pool)
            .await?;
    assert!(
        check_at.is_some(),
        "delayed rule must set nextIncidentRuleCheckAt"
    );

    // Backdate createdAt & nextIncidentRuleCheckAt and run worker job.
    sqlx::query(
        r#"UPDATE "Alert"
           SET "createdAt" = NOW() - INTERVAL '10 minutes',
               "nextIncidentRuleCheckAt" = NOW() - INTERVAL '1 minute'
           WHERE "_id" = $1"#,
    )
    .bind(a3_id)
    .execute(pool)
    .await?;

    let deps = build_executor_deps(pool, build_service(pool)?);
    let declared = run_domain_job(&deps, "AlertIncidentRule:DeclareIncidentsWhenWaitIsUp").await?;
    assert_eq!(declared, 1);

    let worker_incidents: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Incident"
           WHERE "projectId" = $1 AND "alertIncidentRuleId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(p.project_id)
    .bind(rule_wait)
    .fetch_one(pool)
    .await?;
    assert_eq!(worker_incidents, 1);

    Ok(())
}

/// An incident that a rule declares from an alert belongs to whoever created the alert, who is
/// told of it, and has no root cause while nobody has found one. The alert's feed says which rule
/// ran and what came of it: the incident it declared, or the open one that the alert joined.
/// An incident a rule declared: its ID and title, its root cause and the cause of its first state,
/// and the people who own it.
type DeclaredIncident = (Uuid, String, Option<String>, Option<String>, Vec<Uuid>);

#[test]
fn an_incident_declared_from_an_alert_is_its_creators_pg() -> TestResult {
    on_a_deep_stack(an_incident_declared_from_an_alert_is_its_creators)
}

async fn an_incident_declared_from_an_alert_is_its_creators() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let p = seed_project(&pool).await?;
    let (project, alice) = (p.project_id, p.user_a);
    let service = Arc::new(build_service(&pool)?);
    let monitor = insert_monitor(&pool, project, "Database", p.mon_status_op).await?;
    // The first rule declares at once, the second after a minute.
    for (order, name, title) in [(0, "At *once*", "Disk.*"), (1, "Later", "Queue.*")] {
        sqlx::query(
            r#"INSERT INTO "AlertIncidentRule"
               ("_id", "version", "projectId", "name", "order", "isEnabled", "alertTitlePattern",
                "incidentSeverityId", "declareAfterInMinutes", "groupAlertsIntoExistingIncident",
                "groupByMonitor", "createdAt", "updatedAt")
               VALUES (gen_random_uuid(), 1, $1, $2, $3, TRUE, $4, $5, $3, TRUE, TRUE, NOW(), NOW())"#,
        )
        .bind(project)
        .bind(name)
        .bind(order)
        .bind(title)
        .bind(p.sev_high)
        .execute(&pool)
        .await?;
    }
    let mut alerts = Vec::new();
    for title in ["Disk is full", "Disk is still full", "Queue is long"] {
        let data = obj(json!({
            "projectId": project,
            "title": title,
            "monitorId": monitor,
            "alertSeverityId": p.alert_sev_high,
        }));
        let props = owner_props(alice, project);
        let created = service
            .create(table("Alert")?, data, &props, Vec::new())
            .await?;
        alerts.push(id_of(&created.record)?);
    }

    // The third alert has waited its minute.
    sqlx::query(
        r#"UPDATE "Alert" SET "createdAt" = NOW() - INTERVAL '1 minute', "nextIncidentRuleCheckAt" = NOW()
           WHERE "_id" = $1"#,
    )
    .bind(alerts[2])
    .execute(&pool)
    .await?;
    let mailbox = Mailbox::default();
    let mail = mail_service(&service, &mailbox);
    let deps = build_executor_deps(&pool, build_service(&pool)?).with_mail_service(Arc::new(mail));
    run_domain_job(&deps, "AlertIncidentRule:DeclareIncidentsWhenWaitIsUp").await?;

    let incidents: Vec<DeclaredIncident> = sqlx::query_as(
        r#"SELECT i."_id", i."title", i."rootCause", t."rootCause",
                  ARRAY(SELECT o."userId" FROM "IncidentOwnerUser" o
                        WHERE o."incidentId" = i."_id" AND o."deletedAt" IS NULL)
           FROM "Incident" i JOIN "IncidentStateTimeline" t ON t."incidentId" = i."_id"
           ORDER BY i."incidentNumber""#,
    )
    .fetch_all(&pool)
    .await?;
    let [(at_once, ..), (later, ..)] = incidents[..] else {
        return Err(format!("not two incidents: {incidents:?}").into());
    };
    assert_eq!(
        incidents,
        [
            (at_once, "Disk is full".to_string(), None, None, vec![alice]),
            (later, "Queue is long".to_string(), None, None, vec![alice]),
        ]
    );

    let link = |id: Uuid, number: i32| {
        format!("**[Incident #{number}](http://localhost/dashboard/{project}/incidents/{id})**")
    };
    let mut told = Vec::new();
    for alert in alerts {
        let entries: Vec<String> = sqlx::query_scalar(
            r#"SELECT "feedInfoInMarkdown" FROM "AlertFeed"
               WHERE "alertId" = $1 AND "alertFeedEventType" = 'IncidentRuleExecuted'"#,
        )
        .bind(alert)
        .fetch_all(&pool)
        .await?;
        told.push(entries);
    }
    assert_eq!(
        told,
        [
            [format!(
                "🚨 **Alert Incident Rule executed:** **At \\*once\\***\n\nDeclared {} from this alert.",
                link(at_once, 1)
            )],
            [format!(
                "🔗 **Alert Incident Rule executed:** **At \\*once\\***\n\nLinked this alert to open {} instead of declaring a new incident.",
                link(at_once, 1)
            )],
            [format!(
                "🚨 **Alert Incident Rule executed:** **Later**\n\nDeclared {} from this alert: it had stayed unresolved for 1 minute.",
                link(later, 2)
            )],
        ]
    );

    // Nobody in the project is a Project Owner, who would be told of an incident without owners.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "GlobalConfig" ("_id", "version", "emailServerType", "smtpHost", "smtpPort", "smtpFromEmail", "smtpFromName")
             VALUES ('{server}', 1, 'Custom SMTP', 'smtp.example.com', 587, 'alerts@example.com', 'OneUptime')
             ON CONFLICT ("_id") DO UPDATE SET "emailServerType" = EXCLUDED."emailServerType",
               "smtpHost" = EXCLUDED."smtpHost", "smtpPort" = EXCLUDED."smtpPort",
               "smtpFromEmail" = EXCLUDED."smtpFromEmail", "smtpFromName" = EXCLUDED."smtpFromName";
           UPDATE "User" SET "isEmailVerified" = TRUE;
           INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email", "isVerified", "verificationCode")
             VALUES (gen_random_uuid(), 1, '{project}', '{alice}', 'alice@wave4.test', TRUE, '000000');
           INSERT INTO "UserNotificationEmailRollupSetting" ("_id", "version", "projectId", "userId", "isEnabled")
             VALUES (gen_random_uuid(), 1, '{project}', '{alice}', FALSE);
           INSERT INTO "UserNotificationSetting" ("_id", "version", "projectId", "userId", "eventType", "alertByEmail")
             VALUES (gen_random_uuid(), 1, '{project}', '{alice}', '{EVENT_INCIDENT_CREATED_OWNER}', TRUE);
           UPDATE "Incident" SET "createdAt" = "createdAt" - INTERVAL '10 minutes'"#,
        server = Uuid::nil(),
    )))
    .execute(&pool)
    .await?;
    run_domain_job(&deps, "IncidentOwner:SendCreatedResourceEmail").await?;
    let emails = std::mem::take(&mut *mailbox.0.lock());
    let mut said: Vec<(&str, bool, bool)> = emails
        .iter()
        .map(|email| {
            let is_of = |title: &str| email.subject.contains(title);
            (
                email.to.as_str(),
                is_of("Disk is full"),
                is_of("Queue is long"),
            )
        })
        .collect();
    said.sort_unstable();
    assert_eq!(
        said,
        [
            ("alice@wave4.test", false, true),
            ("alice@wave4.test", true, false),
        ],
        "{emails:?}"
    );
    Ok(())
}

// ============================================================================
// #14419: SLA recalculation, breach detection, and note reminders via PgService
// ============================================================================

#[test]
fn incident_sla_recalculation_breach_and_note_reminders_pg() -> TestResult {
    on_a_deep_stack(incident_sla_recalculation_breach_and_note_reminders)
}

async fn incident_sla_recalculation_breach_and_note_reminders() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let pool = &pool;
    ensure_ou_jobs_table(pool).await?;
    let p = seed_project(pool).await?;
    let service = build_service(pool)?;

    let rule_high = Uuid::new_v4();
    let rule_low = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSlaRule"
           ("_id", "version", "projectId", "name", "order", "isEnabled",
            "responseTimeInMinutes", "resolutionTimeInMinutes",
            "internalNoteReminderIntervalInMinutes", "publicNoteReminderIntervalInMinutes",
            "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Sev1 SLA', 1, TRUE, 10, 30, 5, 10, NOW(), NOW())"#,
    )
    .bind(rule_high)
    .bind(p.project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSlaRuleIncidentSeverity" ("incidentSlaRuleId", "incidentSeverityId")
           VALUES ($1, $2)"#,
    )
    .bind(rule_high)
    .bind(p.sev_high)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentSlaRule"
           ("_id", "version", "projectId", "name", "order", "isEnabled",
            "responseTimeInMinutes", "resolutionTimeInMinutes", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Sev3 SLA', 2, TRUE, 60, 240, NOW(), NOW())"#,
    )
    .bind(rule_low)
    .bind(p.project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSlaRuleIncidentSeverity" ("incidentSlaRuleId", "incidentSeverityId")
           VALUES ($1, $2)"#,
    )
    .bind(rule_low)
    .bind(p.sev_low)
    .execute(pool)
    .await?;

    // Start incident in Sev 3 -> matches Sev3 SLA.
    let inc_id = id_of(
        &service
            .create(
                table("Incident")?,
                obj(json!({
                    "projectId": p.project_id,
                    "title": "API slow",
                    "incidentSeverityId": p.sev_low,
                })),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?
            .record,
    )?;

    let initial_rule: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "incidentSlaRuleId" FROM "IncidentSla" WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(inc_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(initial_rule, Some(rule_low));

    // Upgrade incident to Sev 1 -> SLA recalculates to Sev1 SLA!
    service
        .update_by(
            table("Incident")?,
            UpdateBy::new(
                obj(json!({ "_id": inc_id })),
                obj(json!({ "incidentSeverityId": p.sev_high })),
                InteractionProps::root(),
            ),
        )
        .await?;

    let updated_rule: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "incidentSlaRuleId" FROM "IncidentSla" WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(inc_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(updated_rule, Some(rule_high));

    // Backdate deadlines & slaStartedAt, then run breach & note reminder jobs.
    sqlx::query(
        r#"UPDATE "IncidentSla"
           SET "slaStartedAt" = NOW() - INTERVAL '60 minutes',
               "responseDeadline" = NOW() - INTERVAL '50 minutes',
               "resolutionDeadline" = NOW() - INTERVAL '30 minutes'
           WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(inc_id)
    .execute(pool)
    .await?;

    let deps = build_executor_deps(pool, build_service(pool)?);
    let breached = run_domain_job(&deps, "IncidentSla:CheckSlaBreaches").await?;
    assert_eq!(breached, 1);

    let sla_status: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "IncidentSla" WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(inc_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(sla_status, "Resolution Breached");

    let reminders_sent = run_domain_job(&deps, "IncidentSla:SendNoteReminders").await?;
    assert_eq!(
        reminders_sent, 2,
        "expected 1 internal + 1 public note reminder"
    );

    let internal_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentInternalNote" WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(inc_id)
    .fetch_one(pool)
    .await?;
    let public_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentPublicNote" WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(inc_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(internal_count, 1);
    assert_eq!(public_count, 1);

    Ok(())
}

// ============================================================================
// #14419: Reminder rules (schedule, order-based stop state, target & message)
// ============================================================================

#[test]
fn reminder_rules_schedule_order_stop_state_target_and_message_pg() -> TestResult {
    on_a_deep_stack(reminder_rules_schedule_order_stop_state_target_and_message)
}

async fn reminder_rules_schedule_order_stop_state_target_and_message() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let pool = &pool;
    ensure_ou_jobs_table(pool).await?;
    let p = seed_project(pool).await?;
    let service = build_service(pool)?;

    service
        .create(
            table("IncidentReminderRule")?,
            obj(json!({
                "projectId": p.project_id,
                "name": "Unack Reminder",
                "order": 1,
                "isEnabled": true,
                "reminderIntervalInMinutes": 15,
                "stopRemindersOnState": "Acknowledged",
                "reminderTarget": "WorkspaceChannelsOnly",
                "reminderMessage": "Please triage this incident ASAP!",
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;

    let inc_id = id_of(
        &service
            .create(
                table("Incident")?,
                obj(json!({
                    "projectId": p.project_id,
                    "title": "Cache miss storm",
                    "incidentSeverityId": p.sev_high,
                })),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?
            .record,
    )?;

    let next_at: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "nextReminderNotificationAt" FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(inc_id)
    .fetch_one(pool)
    .await?;
    assert!(next_at.is_some(), "new incident must schedule reminder");

    // Make reminder due now & execute worker job.
    sqlx::query(
        r#"UPDATE "Incident"
           SET "nextReminderNotificationAt" = NOW() - INTERVAL '1 minute'
           WHERE "_id" = $1"#,
    )
    .bind(inc_id)
    .execute(pool)
    .await?;

    let deps = build_executor_deps(pool, build_service(pool)?);
    let sent = run_domain_job(&deps, "IncidentOwner:SendUnresolvedReminderNotification").await?;
    assert_eq!(sent, 1);

    let (sent_count, next_after): (i32, Option<chrono::DateTime<Utc>>) = sqlx::query_as(
        r#"SELECT COALESCE("reminderNotificationSentCount", 0)::int, "nextReminderNotificationAt"
           FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(inc_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(sent_count, 1);
    assert!(next_after.is_some());

    // A channels-only rule posts a status check-in, ending with the rule's own words, and
    // tells no owner.
    let feed_hit: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentFeed"
           WHERE "incidentId" = $1
             AND "feedInfoInMarkdown" LIKE '🔔 **Incident status check-in for [Incident %'
             AND "feedInfoInMarkdown" LIKE '%Please triage this incident ASAP!'"#,
    )
    .bind(inc_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(feed_hit, 1, "custom reminderMessage must be used");
    let owners_told: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OwnerNotificationDelivery" WHERE "resourceId" = $1"#,
    )
    .bind(inc_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(owners_told, 0, "a channels-only reminder tells no owner");

    // Transition to custom "Investigating" state (order > Acknowledged) -> stops reminders!
    service
        .create(
            table("IncidentStateTimeline")?,
            obj(json!({
                "projectId": p.project_id,
                "incidentId": inc_id,
                "incidentStateId": p.inc_investigating,
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;

    let cleared: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "nextReminderNotificationAt" FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(inc_id)
    .fetch_one(pool)
    .await?;
    assert!(
        cleared.is_none(),
        "custom state past Acknowledged must stop reminders"
    );

    Ok(())
}

/// A reminder comes when its rule says, whoever acknowledges the record until then. It stops
/// once the record is resolved, and starts again when the row that resolved it is deleted, which
/// is how a record is opened again.
#[test]
fn a_state_change_does_not_put_off_a_reminder_pg() -> TestResult {
    on_a_deep_stack(a_state_change_does_not_put_off_a_reminder)
}

async fn a_state_change_does_not_put_off_a_reminder() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let p = seed_project(&pool).await?;
    let told = ToldWorkflows::install(&pool);
    let service = &build_service(&pool)?;
    let root = &InteractionProps::root();
    let create = |name: &'static str, data: Value| {
        let mut data = obj(data);
        data.insert("projectId".to_string(), json!(p.project_id));
        async move {
            let created = service.create(table(name)?, data, root, Vec::new()).await?;
            id_of(&created.record)
        }
    };
    for (record, rule, data, [timeline, record_key, state_key], open, over) in [
        (
            "Incident",
            "IncidentReminderRule",
            json!({ "title": "Checkout is down", "incidentSeverityId": p.sev_high }),
            ["IncidentStateTimeline", "incidentId", "incidentStateId"],
            vec![p.inc_ack, p.inc_investigating],
            p.inc_resolved,
        ),
        (
            "Alert",
            "AlertReminderRule",
            json!({ "title": "Disk is full", "alertSeverityId": p.alert_sev_high }),
            ["AlertStateTimeline", "alertId", "alertStateId"],
            vec![p.alert_ack],
            p.alert_resolved,
        ),
        (
            "ScheduledMaintenance",
            "ScheduledMaintenanceReminderRule",
            json!({
                "title": "New switches",
                "startsAt": Utc::now() - Duration::minutes(10),
                "endsAt": Utc::now() + Duration::hours(2),
            }),
            [
                "ScheduledMaintenanceStateTimeline",
                "scheduledMaintenanceId",
                "scheduledMaintenanceStateId",
            ],
            vec![p.maint_ongoing],
            p.maint_ended,
        ),
    ] {
        let hourly =
            json!({ "name": "Hourly", "reminderIntervalInMinutes": 60, "isEnabled": true });
        create(rule, hourly).await?;
        let id = create(record, data).await?;
        // As if it had been created four minutes ago.
        let due: chrono::DateTime<Utc> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{record}" SET "nextReminderNotificationAt" = "nextReminderNotificationAt" - INTERVAL '4 minutes'
               WHERE "_id" = $1 RETURNING "nextReminderNotificationAt""#
        )))
        .bind(id)
        .fetch_one(&pool)
        .await?;
        let pool = &pool;
        let next_reminder = || async move {
            sqlx::query_scalar::<_, Option<chrono::DateTime<Utc>>>(sqlx::AssertSqlSafe(format!(
                r#"SELECT "nextReminderNotificationAt" FROM "{record}" WHERE "_id" = $1"#
            )))
            .bind(id)
            .fetch_one(pool)
            .await
        };

        for state in open {
            create(timeline, json!({ record_key: id, state_key: state })).await?;
            assert_eq!(next_reminder().await?, Some(due), "{record}");
        }
        let resolving = create(timeline, json!({ record_key: id, state_key: over })).await?;
        assert_eq!(next_reminder().await?, None, "{record}");

        let delete = DeleteBy::by_id(resolving, InteractionProps::root());
        service.delete_by(table(timeline)?, delete).await?;
        let reopened = next_reminder().await?;
        let reopened = reopened.ok_or("a record that is open again is reminded of again")?;
        let after = reopened - Utc::now() - Duration::minutes(60);
        assert_eq!(after.num_minutes(), 0, "{record}");

        // Workflows that watch the record hear of the reminder its rule set. When its state
        // stops or restarts it, they have started for the change of the state.
        let mut columns = told.columns_updated(record);
        columns.retain(|column| column == "nextReminderNotificationAt");
        assert_eq!(columns.len(), 1, "{record}");
    }
    Ok(())
}

/// A new, changed or deleted reminder rule reaches every open record, however many are open:
/// the older ones are those somebody should be reminded of. Here the reminders of a thousand newer
/// ones are off. Whoever saves the rule waits for none of them: a job works them out.
#[test]
fn a_reminder_rule_reaches_every_open_record_pg() -> TestResult {
    on_a_deep_stack(a_reminder_rule_reaches_every_open_record)
}

async fn a_reminder_rule_reaches_every_open_record() -> TestResult {
    const NEWER: i64 = 1_000;
    const OLDER: i64 = 5;
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let p = seed_project(&pool).await?;
    let service = build_service(&pool)?;
    let deps = build_executor_deps(&pool, build_service(&pool)?);
    let root = InteractionProps::root();
    for (record, state, severity, insert) in [
        (
            "Incident",
            p.inc_created,
            Some(p.sev_high),
            r#"INSERT INTO "Incident" ("version", "projectId", "title", "slug",
                   "currentIncidentStateId", "incidentSeverityId", "createdAt", "enableReminders")
               SELECT 1, $1, 'Number ' || n, 'number-' || n, $2, $3,
                      NOW() - MAKE_INTERVAL(mins => n), n > $4::int
               FROM generate_series(1, $4::int + $5::int) n"#,
        ),
        (
            "Alert",
            p.alert_created,
            Some(p.alert_sev_high),
            r#"INSERT INTO "Alert" ("version", "projectId", "title",
                   "currentAlertStateId", "alertSeverityId", "createdAt", "enableReminders")
               SELECT 1, $1, 'Number ' || n, $2, $3,
                      NOW() - MAKE_INTERVAL(mins => n), n > $4::int
               FROM generate_series(1, $4::int + $5::int) n"#,
        ),
        (
            "ScheduledMaintenance",
            p.maint_ongoing,
            None,
            r#"INSERT INTO "ScheduledMaintenance" ("version", "projectId", "title", "slug",
                   "currentScheduledMaintenanceStateId", "createdByUserId", "startsAt", "endsAt",
                   "createdAt", "enableReminders")
               SELECT 1, $1, 'Number ' || n, 'number-' || n, $2, $3,
                      NOW() - INTERVAL '1 hour', NOW() + INTERVAL '1 day',
                      NOW() - MAKE_INTERVAL(mins => n), n > $4::int
               FROM generate_series(1, $4::int + $5::int) n"#,
        ),
    ] {
        sqlx::query(insert)
            .bind(p.project_id)
            .bind(state)
            .bind(severity)
            .bind(NEWER)
            .bind(OLDER)
            .execute(&pool)
            .await?;
        let next = r#""nextReminderNotificationAt""#;
        let how_many = async |condition: &str| -> TestResult<i64> {
            Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT COUNT(*) FROM "{record}" WHERE {next} {condition}"#
            )))
            .fetch_one(&pool)
            .await?)
        };

        let rules = table(&format!("{record}ReminderRule"))?;
        let rule = service
            .create(
                rules,
                obj(json!({
                    "projectId": p.project_id,
                    "name": "Hourly",
                    "reminderIntervalInMinutes": 60,
                    "isEnabled": true,
                })),
                &root,
                Vec::new(),
            )
            .await?;
        let rule = id_of(&rule.record)?;
        assert_eq!(how_many("IS NULL").await?, NEWER + OLDER, "{record}");
        assert_eq!(work_out_next_reminders(&deps).await?, 1, "{record}");
        let hourly = "< NOW() + INTERVAL '1 hour'";
        assert_eq!(how_many(hourly).await?, OLDER, "{record}");

        let twice_a_day = obj(json!({ "reminderIntervalInMinutes": 720 }));
        service
            .update_by(rules, UpdateBy::by_id(rule, twice_a_day, root.clone()))
            .await?;
        assert_eq!(how_many(hourly).await?, OLDER, "{record}");
        assert_eq!(work_out_next_reminders(&deps).await?, 1, "{record}");
        let twice_a_day = "> NOW() + INTERVAL '10 hours'";
        assert_eq!(how_many(twice_a_day).await?, OLDER, "{record}");

        service
            .delete_by(rules, DeleteBy::by_id(rule, root.clone()))
            .await?;
        assert_eq!(how_many(twice_a_day).await?, OLDER, "{record}");
        assert_eq!(work_out_next_reminders(&deps).await?, 1, "{record}");
        assert_eq!(how_many("IS NULL").await?, NEWER + OLDER, "{record}");
    }
    Ok(())
}

/// The audit entry of an incident or alert that a workflow moved says what the workflow ran as,
/// and who gave it that, as the entry of the new line in its timeline does.
#[test]
fn a_record_a_workflow_moves_is_audited_with_what_it_ran_as_pg() -> TestResult {
    on_a_deep_stack(a_record_a_workflow_moves_is_audited_with_what_it_ran_as)
}

async fn a_record_a_workflow_moves_is_audited_with_what_it_ran_as() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let p = seed_project(&pool).await?;
    let audit = Arc::new(RecordingAuditEmitter::default());
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: all_hooks(&pool)?,
            audit_emitter: Some(audit.clone()),
            encryption_secret: "wave4-test-secret".to_string(),
            ..PgServiceConfig::default()
        },
    );
    let ran_as = WorkflowRunAsAudit {
        run_as: "CustomRole".to_string(),
        custom_role_name: Some("Project Admin".to_string()),
        given_by_user_id: Some(p.user_a.to_string()),
        given_by_api_key_id: None,
        given_by_name: Some("Alice".to_string()),
    };
    let workflow = InteractionProps {
        workflow_id: Some(Uuid::new_v4().to_string()),
        workflow_name: Some("Close what is old".to_string()),
        workflow_run_as_audit: Some(ran_as.clone()),
        ..InteractionProps::root()
    };
    let create = async |name: &str, data: Value, props: &InteractionProps| -> TestResult<Uuid> {
        let mut data = obj(data);
        data.insert("projectId".to_string(), json!(p.project_id));
        let created = service
            .create(table(name)?, data, props, Vec::new())
            .await?;
        id_of(&created.record)
    };
    for (record, severity, record_key, state_key, state) in [
        (
            "Incident",
            json!({ "incidentSeverityId": p.sev_high }),
            "incidentId",
            "incidentStateId",
            p.inc_ack,
        ),
        (
            "Alert",
            json!({ "alertSeverityId": p.alert_sev_high }),
            "alertId",
            "alertStateId",
            p.alert_ack,
        ),
    ] {
        let mut data = obj(severity);
        data.insert("title".to_string(), json!("Disk is full"));
        let id = create(record, Value::Object(data), &InteractionProps::root()).await?;
        let earlier = audit.updates().len();
        let moved = json!({ record_key: id, state_key: state });
        create(&format!("{record}StateTimeline"), moved, &workflow).await?;
        let state_column = format!("current{record}StateId");
        let entries: Vec<_> = audit
            .updates()
            .into_iter()
            .skip(earlier)
            .filter(|update| {
                update.event.table_name == record && update.after.contains_key(&state_column)
            })
            .map(|update| {
                (
                    update.event.workflow_name,
                    update.event.workflow_run_as_audit,
                )
            })
            .collect();
        assert_eq!(
            entries,
            [(Some("Close what is old".to_string()), Some(ran_as.clone()))],
            "{record}"
        );
    }
    Ok(())
}

/// Whoever moves a record on without a word why is named as the cause: in its state timeline,
/// and in its feed. A cause that was given stays, and a change nobody made names nobody.
#[test]
fn a_state_change_by_hand_says_who_made_it_pg() -> TestResult {
    on_a_deep_stack(a_state_change_by_hand_says_who_made_it)
}

async fn a_state_change_by_hand_says_who_made_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let p = seed_project(&pool).await?;
    let service = &build_service(&pool)?;
    let project = p.project_id;
    let (alice, root) = (owner_props(p.user_a, project), InteractionProps::root());
    let mut by_key = root.clone();
    by_key.api_key_id = Some(Uuid::new_v4().to_string());
    by_key.api_key_name = Some("Deploys".to_string());
    let create = async |name: &str, data: Value, props: &InteractionProps| -> TestResult<PgRow> {
        let mut data = obj(data);
        data.insert("projectId".to_string(), json!(project));
        let created = service
            .create(table(name)?, data, props, Vec::new())
            .await?;
        Ok(created.record)
    };
    let person =
        |name: &str, id: Uuid| format!("[{name}](http://localhost/dashboard/{project}/users/{id})");
    let of_incidents = (
        "incidentStateId",
        [p.inc_ack, p.inc_investigating, p.inc_resolved, p.inc_closed],
    );
    // A record only moves on in the order of its states, so alerts get one after Closed.
    let alert_reviewed = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order",
               "isCreatedState", "isAcknowledgedState", "isResolvedState")
           VALUES ($1, 1, $2, 'Reviewed', '#10b981', 5, FALSE, FALSE, FALSE)"#,
    )
    .bind(alert_reviewed)
    .bind(project)
    .execute(&pool)
    .await?;
    let of_alerts = (
        "alertStateId",
        [
            p.alert_ack,
            p.alert_resolved,
            p.alert_closed,
            alert_reviewed,
        ],
    );
    for (record, severity, record_key, (state_key, states), said) in [
        (
            "Incident",
            json!({ "incidentSeverityId": p.sev_high }),
            "incidentId",
            of_incidents,
            "Incident state created by",
        ),
        (
            "Alert",
            json!({ "alertSeverityId": p.alert_sev_high }),
            "alertId",
            of_alerts,
            "Alert state created by",
        ),
        (
            "IncidentEpisode",
            json!({}),
            "incidentEpisodeId",
            of_incidents,
            "Episode state created by",
        ),
        (
            "AlertEpisode",
            json!({}),
            "alertEpisodeId",
            of_alerts,
            "Episode state created by",
        ),
    ] {
        let mut data = obj(severity);
        data.insert("title".to_string(), json!("Checkout is down"));
        let id = id_of(&create(record, Value::Object(data), &root).await?)?;
        let given = "Failed over to the **second** site.";
        let mut causes = Vec::new();
        for (state, by, extra) in [
            (states[0], &alice, json!({})),
            // As a chat button or the link of a page writes it.
            (states[1], &root, json!({ "createdByUserId": p.user_b })),
            (states[2], &alice, json!({ "rootCause": given })),
            (states[3], &by_key, json!({})),
        ] {
            let mut data = obj(extra);
            data.insert(record_key.to_string(), json!(id));
            data.insert(state_key.to_string(), json!(state));
            let timeline = format!("{record}StateTimeline");
            let row = id_of(&create(&timeline, Value::Object(data), by).await?)?;
            let cause: Option<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT "rootCause" FROM "{timeline}" WHERE "_id" = $1"#
            )))
            .bind(row)
            .fetch_one(&pool)
            .await?;
            causes.push(cause);
        }
        let by_alice = format!("{said} {}", person("Alice", p.user_a));
        let by_bob = format!("{said} {}", person("Bob", p.user_b));
        assert_eq!(
            causes,
            [
                Some(by_alice.clone()),
                Some(by_bob.clone()),
                Some(given.to_string()),
                None
            ],
            "{record}"
        );
        let in_feed: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "moreInformationInMarkdown" FROM "{record}Feed"
               WHERE "{record_key}" = $1 AND "moreInformationInMarkdown" LIKE '**Cause:**%'
               ORDER BY "createdAt", "_id""#
        )))
        .bind(id)
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            in_feed,
            [by_alice, by_bob, given.to_string()].map(|cause| format!("**Cause:**\n{cause}")),
            "{record}"
        );
    }
    Ok(())
}

// ============================================================================
// #14419: Node-parity grouping (waiting buffer, criteria, suppress) & member hooks
// ============================================================================

#[test]
fn node_parity_grouping_waiting_buffer_suppress_and_member_hooks_pg() -> TestResult {
    on_a_deep_stack(node_parity_grouping_waiting_buffer_suppress_and_member_hooks)
}

async fn node_parity_grouping_waiting_buffer_suppress_and_member_hooks() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let pool = &pool;
    ensure_ou_jobs_table(pool).await?;
    let p = seed_project(pool).await?;
    let service = build_service(pool)?;

    let ep_lbl = insert_label(pool, p.project_id, "grouped").await?;
    let mon_id = insert_monitor(pool, p.project_id, "Edge Proxy", p.mon_status_op).await?;

    let rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertGroupingRule"
           ("_id", "version", "projectId", "name", "priority", "isEnabled",
            "alertTitlePattern", "groupByMonitor", "enableTimeWindow",
            "enableMinimumAlertCount", "minimumAlertCount",
            "suppressAlertNotifications", "defaultAssignToUserId",
            "episodeTitleTemplate", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Edge Burst', 1, TRUE, 'Edge.*', TRUE, FALSE,
                   TRUE, 2, TRUE, $3, 'Burst: {{alertTitle}} ({{alertCount}})', NOW(), NOW())"#,
    )
    .bind(rule_id)
    .bind(p.project_id)
    .bind(p.user_a)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertGroupingRuleEpisodeLabel" ("alertGroupingRuleId", "labelId")
           VALUES ($1, $2)"#,
    )
    .bind(rule_id)
    .bind(ep_lbl)
    .execute(pool)
    .await?;

    // Alert 1 -> buffered in DB via groupingWaitKey; per Node parity (`A4-T2-02`), alerts waiting
    // for `minimumAlertCount > 1` are NOT suppressed (so paging/notifications still fire if a 2nd
    // alert never arrives).
    let a1_id = id_of(
        &service
            .create(
                table("Alert")?,
                obj(json!({
                    "projectId": p.project_id,
                    "title": "Edge 503 error",
                    "monitorId": mon_id,
                    "alertSeverityId": p.alert_sev_low,
                })),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?
            .record,
    )?;

    let (wait_key_1, ep_1, notified_1, held_1): (
        Option<String>,
        Option<Uuid>,
        bool,
        Option<chrono::DateTime<Utc>>,
    ) = sqlx::query_as(
        r#"SELECT "groupingWaitKey", "alertEpisodeId",
                  COALESCE("isOwnerNotifiedOfAlertCreation", FALSE),
                  "createdNotificationHeldAt"
           FROM "Alert" WHERE "_id" = $1"#,
    )
    .bind(a1_id)
    .fetch_one(pool)
    .await?;
    assert!(wait_key_1.is_some(), "alert 1 must be buffered in DB");
    assert!(ep_1.is_none());
    assert!(
        !notified_1 && held_1.is_none(),
        "waiting alert must release created notification hold rather than suppressing it (A4-T2-02)"
    );

    // Alert 2 -> reaches minimumAlertCount=2, flushes BOTH alerts into new episode, and IS
    // suppressed because `grouped == true` and `suppressAlertNotifications == true`!
    let a2_id = id_of(
        &service
            .create(
                table("Alert")?,
                obj(json!({
                    "projectId": p.project_id,
                    "title": "Edge 504 error",
                    "monitorId": mon_id,
                    "alertSeverityId": p.alert_sev_high,
                })),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?
            .record,
    )?;

    let (a2_ep, notified_2, held_2): (Option<Uuid>, bool, Option<chrono::DateTime<Utc>>) =
        sqlx::query_as(
            r#"SELECT "alertEpisodeId",
                      COALESCE("isOwnerNotifiedOfAlertCreation", FALSE),
                      "createdNotificationHeldAt"
               FROM "Alert" WHERE "_id" = $1"#,
        )
        .bind(a2_id)
        .fetch_one(pool)
        .await?;
    assert!(
        notified_2 && held_2.is_none(),
        "grouped alert must suppress created notification when suppressAlertNotifications=true"
    );

    let (a1_ep, a1_wait_after): (Option<Uuid>, Option<String>) = sqlx::query_as(
        r#"SELECT "alertEpisodeId", "groupingWaitKey" FROM "Alert" WHERE "_id" = $1"#,
    )
    .bind(a1_id)
    .fetch_one(pool)
    .await?;
    assert!(a1_ep.is_some());
    assert_eq!(a1_ep, a2_ep);
    assert!(a1_wait_after.is_none());

    let ep_id = a1_ep.ok_or("missing episode id")?;
    let (ep_title, ep_count, ep_sev, ep_assignee): (String, i32, Option<Uuid>, Option<Uuid>) =
        sqlx::query_as(
            r#"SELECT "title", "alertCount"::int, "alertSeverityId", "assignedToUserId"
               FROM "AlertEpisode" WHERE "_id" = $1"#,
        )
        .bind(ep_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(ep_count, 2);
    assert_eq!(
        ep_sev,
        Some(p.alert_sev_high),
        "episode must take highest member severity"
    );
    assert_eq!(ep_assignee, Some(p.user_a));
    assert!(
        ep_title.contains("(2)"),
        "unexpected rendered title: {ep_title}"
    );

    let ep_labels: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "labelId" FROM "AlertEpisodeLabel" WHERE "alertEpisodeId" = $1"#,
    )
    .bind(ep_id)
    .fetch_all(pool)
    .await?;
    assert!(ep_labels.contains(&ep_lbl));

    // Verify AlertEpisodeMember hooks: single-episode enforcement + member delete cleanup.
    sqlx::query(r#"UPDATE "Project" SET "limitAlertsToOneEpisode" = TRUE WHERE "_id" = $1"#)
        .bind(p.project_id)
        .execute(pool)
        .await?;
    let other_ep = id_of(
        &service
            .create(
                table("AlertEpisode")?,
                obj(json!({ "projectId": p.project_id, "title": "Other ep" })),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?
            .record,
    )?;
    let dup_res = service
        .create(
            table("AlertEpisodeMember")?,
            obj(json!({
                "projectId": p.project_id,
                "alertEpisodeId": other_ep,
                "alertId": a1_id,
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await;
    assert!(
        dup_res.is_err(),
        "limitAlertsToOneEpisode must reject second episode"
    );

    // Delete membership of a1 -> clears a1.alertEpisodeId and decrements ep.alertCount to 1!
    service
        .delete_by(
            table("AlertEpisodeMember")?,
            DeleteBy::new(
                obj(json!({ "alertEpisodeId": ep_id, "alertId": a1_id })),
                InteractionProps::root(),
            ),
        )
        .await?;

    let a1_ep_after: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "alertEpisodeId" FROM "Alert" WHERE "_id" = $1"#)
            .bind(a1_id)
            .fetch_one(pool)
            .await?;
    let ep_count_after: i32 =
        sqlx::query_scalar(r#"SELECT "alertCount"::int FROM "AlertEpisode" WHERE "_id" = $1"#)
            .bind(ep_id)
            .fetch_one(pool)
            .await?;
    assert!(a1_ep_after.is_none());
    assert_eq!(ep_count_after, 1);

    Ok(())
}

/// A template's events keep their time of day in its time zone: one that is none is refused, and
/// a template that names none takes the zone its creator saw the times in.
#[test]
fn a_maintenance_template_is_in_a_time_zone_there_is_pg() -> TestResult {
    on_a_deep_stack(a_maintenance_template_is_in_a_time_zone_there_is)
}

async fn a_maintenance_template_is_in_a_time_zone_there_is() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let p = seed_project(&pool).await?;
    sqlx::query(r#"UPDATE "User" SET "timezone" = 'Asia/Calcutta' WHERE "_id" = $1"#)
        .bind(p.user_a)
        .execute(&pool)
        .await?;
    let service = build_service(&pool)?;
    let templates = table("ScheduledMaintenanceTemplate")?;
    let template = |timezone: Value| {
        obj(json!({
            "projectId": p.project_id,
            "templateName": format!("Patching in {timezone}"),
            "title": "Database Patch Window",
            "timezone": timezone,
        }))
    };
    let refused = "The timezone must be an IANA time zone name, such as \"Europe/Berlin\", \"America/New_York\" or \"UTC\". Events from the template keep the same time of day there all year.";
    let owner = owner_props(p.user_a, p.project_id);
    for (props, written, stored) in [
        (&owner, json!(" europe/berlin "), "Europe/Berlin"),
        (&owner, json!(""), "Asia/Kolkata"),
        (&InteractionProps::root(), Value::Null, "UTC"),
    ] {
        let created = service
            .create(templates, template(written.clone()), props, Vec::new())
            .await?;
        assert_eq!(created.record["timezone"], stored, "{written}");
    }
    let created = service
        .create(templates, template(json!("Mars/Base")), &owner, Vec::new())
        .await;
    assert!(matches!(&created, Err(DbError::BadData(why)) if why == refused));

    let in_paris = template(json!("Europe/Paris"));
    let in_paris = service
        .create(templates, in_paris, &owner, Vec::new())
        .await?;
    let id = id_of(&in_paris.record)?;
    let zone = || async {
        sqlx::query_scalar::<_, String>(
            r#"SELECT "timezone" FROM "ScheduledMaintenanceTemplate" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&pool)
        .await
    };
    let moved = service
        .update_one_by_id(templates, id, obj(json!({ "timezone": 5 })), None, &owner)
        .await;
    assert!(matches!(&moved, Err(DbError::BadData(why)) if why == refused));
    assert_eq!(zone().await?, "Europe/Paris");
    for (written, stored) in [
        (json!("america/new_york"), "America/New_York"),
        (Value::Null, "UTC"),
    ] {
        let change = obj(json!({ "timezone": written }));
        service
            .update_one_by_id(templates, id, change, None, &owner)
            .await?;
        assert_eq!(zone().await?, stored);
    }
    Ok(())
}

// ============================================================================
// #14420: Recurring ScheduledMaintenanceTemplate, reminders, auto-start/end
// ============================================================================

#[test]
fn recurring_scheduled_maintenance_reminders_and_monitor_pause_pg() -> TestResult {
    on_a_deep_stack(recurring_scheduled_maintenance_reminders_and_monitor_pause)
}

async fn recurring_scheduled_maintenance_reminders_and_monitor_pause() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let pool = &pool;
    ensure_ou_jobs_table(pool).await?;
    let p = seed_project(pool).await?;
    let service = build_service(pool)?;

    let mon_id = insert_monitor(pool, p.project_id, "Core DB", p.mon_status_op).await?;
    let lbl_id = insert_label(pool, p.project_id, "weekly-patch").await?;
    let sp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Public Status', $3, NOW(), NOW())"#,
    )
    .bind(sp_id)
    .bind(p.project_id)
    .bind(format!("sp-{}", sp_id.simple()))
    .execute(pool)
    .await?;

    let now = Utc::now();
    let first_sched = now + Duration::minutes(5);
    let first_start = now + Duration::hours(2);
    let first_end = now + Duration::hours(3);

    let mut create_tpl = CreateBy::new(
        obj(json!({
            "projectId": p.project_id,
            "templateName": "Weekly DB Patch",
            "title": "Database Patch Window",
            "description": "Routine patching",
            "isRecurringEvent": true,
            "firstEventScheduledAt": first_sched.to_rfc3339(),
            "firstEventStartsAt": first_start.to_rfc3339(),
            "firstEventEndsAt": first_end.to_rfc3339(),
            "recurringInterval": { "_type": "Recurring", "value": { "intervalType": "Week", "intervalCount": 1 } },
            "timezone": "America/New_York",
            "changeMonitorStatusToId": p.mon_status_maint,
            "monitors": [{ "_id": mon_id }],
            "statusPages": [{ "_id": sp_id }],
            "labels": [{ "_id": lbl_id }],
            "sendSubscriberNotificationsOnBeforeTheEvent": [{ "_type": "Recurring", "value": { "intervalType": "Hour", "intervalCount": 1 } }],
        })),
        InteractionProps::root(),
    );
    create_tpl
        .misc_data_props
        .insert("ownerUsers".to_string(), json!([p.user_a]));

    let tpl_row = service
        .create_with(table("ScheduledMaintenanceTemplate")?, create_tpl)
        .await?
        .record;
    let tpl_id = id_of(&tpl_row)?;

    // Template hook should compute scheduleNextEventAt and attach owner user.
    let sched_next: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "scheduleNextEventAt" FROM "ScheduledMaintenanceTemplate" WHERE "_id" = $1"#,
    )
    .bind(tpl_id)
    .fetch_one(pool)
    .await?;
    assert!(
        sched_next.is_some_and(|at| (at - first_sched).num_seconds() == 0),
        "a new template waits for its first event, not for {sched_next:?}"
    );

    // Its first event is due as the recurring job runs.
    sqlx::query(
        r#"UPDATE "ScheduledMaintenanceTemplate"
           SET "firstEventScheduledAt" = $2, "scheduleNextEventAt" = $2 WHERE "_id" = $1"#,
    )
    .bind(tpl_id)
    .bind(now - Duration::minutes(1))
    .execute(pool)
    .await?;

    let told = ToldWorkflows::install(pool);
    let deps = build_executor_deps(pool, build_service(pool)?);
    let created = run_domain_job(&deps, "ScheduledMaintenance:ScheduleRecurringEvents").await?;
    assert_eq!(created, 1);
    // The workflows that wait for the template hear when its next event is, once.
    let from_template = told.updated("ScheduledMaintenanceTemplate");
    assert_eq!(from_template.len(), 1, "{from_template:?}");
    assert_eq!(from_template[0].0, tpl_id.to_string());
    assert!(
        from_template[0].1["scheduleNextEventAt"].is_string(),
        "{from_template:?}"
    );

    // Template scheduleNextEventAt must advance ~7 days forward.
    let advanced_next: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "scheduleNextEventAt" FROM "ScheduledMaintenanceTemplate" WHERE "_id" = $1"#,
    )
    .bind(tpl_id)
    .fetch_one(pool)
    .await?;
    assert!(
        advanced_next.is_some_and(|dt| dt > now + Duration::days(6)),
        "expected weekly calendar advance, got {advanced_next:?}"
    );

    // Created event must have relations, owner, AND nextSubscriberNotificationBeforeTheEventAt!
    let (ev_id, before_rem): (Uuid, Option<chrono::DateTime<Utc>>) = sqlx::query_as(
        r#"SELECT "_id", "nextSubscriberNotificationBeforeTheEventAt"
           FROM "ScheduledMaintenance"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(p.project_id)
    .fetch_one(pool)
    .await?;
    assert!(
        before_rem.is_some(),
        "before-event reminder timestamp must be set"
    );

    let copied_mon: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ScheduledMaintenanceMonitor"
           WHERE "scheduledMaintenanceId" = $1 AND "monitorId" = $2"#,
    )
    .bind(ev_id)
    .bind(mon_id)
    .fetch_one(pool)
    .await?;
    let copied_owner: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ScheduledMaintenanceOwnerUser"
           WHERE "scheduledMaintenanceId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(ev_id)
    .bind(p.user_a)
    .fetch_one(pool)
    .await?;
    assert_eq!(copied_mon, 1);
    assert_eq!(copied_owner, 1);

    // Make event due to start and run `ScheduledMaintenance:ChangeStateToOngoing`!
    sqlx::query(
        r#"UPDATE "ScheduledMaintenance"
           SET "startsAt" = NOW() - INTERVAL '1 minute'
           WHERE "_id" = $1"#,
    )
    .bind(ev_id)
    .execute(pool)
    .await?;

    let started = run_domain_job(&deps, "ScheduledMaintenance:ChangeStateToOngoing").await?;
    assert_eq!(started, 1);

    // Ongoing: before-event reminder cleared, monitor paused & status = Maintenance, timeline stitched.
    let (ev_state_on, before_rem_after): (Option<Uuid>, Option<chrono::DateTime<Utc>>) =
        sqlx::query_as(
            r#"SELECT "currentScheduledMaintenanceStateId", "nextSubscriberNotificationBeforeTheEventAt"
               FROM "ScheduledMaintenance" WHERE "_id" = $1"#,
        )
        .bind(ev_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(ev_state_on, Some(p.maint_ongoing));
    assert!(before_rem_after.is_none());
    let changed = told.columns_updated("ScheduledMaintenance");
    assert!(changed.contains(&"nextSubscriberNotificationBeforeTheEventAt".to_string()));

    let (mon_paused, mon_status_on): (bool, Option<Uuid>) = sqlx::query_as(
        r#"SELECT COALESCE("disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", FALSE),
                  "currentMonitorStatusId"
           FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(mon_id)
    .fetch_one(pool)
    .await?;
    assert!(mon_paused);
    assert_eq!(mon_status_on, Some(p.mon_status_maint));

    // Make event due to end and run `ScheduledMaintenance:ChangeStateToEnded`!
    sqlx::query(
        r#"UPDATE "ScheduledMaintenance"
           SET "endsAt" = NOW() - INTERVAL '1 minute'
           WHERE "_id" = $1"#,
    )
    .bind(ev_id)
    .execute(pool)
    .await?;

    let ended = run_domain_job(&deps, "ScheduledMaintenance:ChangeStateToEnded").await?;
    assert_eq!(ended, 1);

    let (mon_paused_end, mon_status_end): (bool, Option<Uuid>) = sqlx::query_as(
        r#"SELECT COALESCE("disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", FALSE),
                  "currentMonitorStatusId"
           FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(mon_id)
    .fetch_one(pool)
    .await?;
    assert!(!mon_paused_end);
    assert_eq!(mon_status_end, Some(p.mon_status_op));

    Ok(())
}

#[test]
fn a_reminder_that_was_due_as_a_maintenance_starts_is_left_to_its_job_pg() -> TestResult {
    on_a_deep_stack(a_reminder_that_was_due_as_a_maintenance_starts_is_left_to_its_job)
}

/// The job that sends the reminders says in the event's feed that it was too late for this one. A
/// reminder that was to come is not due any more.
async fn a_reminder_that_was_due_as_a_maintenance_starts_is_left_to_its_job() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let pool = &pool;
    ensure_ou_jobs_table(pool).await?;
    let p = seed_project(pool).await?;
    let (was_due, to_come) = (Uuid::new_v4(), Uuid::new_v4());
    for (event, reminder_in_minutes) in [(was_due, -1), (to_come, 30)] {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenance"
                   ("_id", "version", "projectId", "title", "slug", "startsAt", "endsAt",
                    "currentScheduledMaintenanceStateId",
                    "nextSubscriberNotificationBeforeTheEventAt")
               VALUES ($1, 1, $2, 'Patch', $3, NOW() - INTERVAL '1 second',
                       NOW() + INTERVAL '1 hour', $4, NOW() + make_interval(mins => $5))"#,
        )
        .bind(event)
        .bind(p.project_id)
        .bind(format!("patch-{}", event.simple()))
        .bind(p.maint_scheduled)
        .bind(reminder_in_minutes)
        .execute(pool)
        .await?;
    }

    let deps = build_executor_deps(pool, build_service(pool)?);
    let started = run_domain_job(&deps, "ScheduledMaintenance:ChangeStateToOngoing").await?;
    assert_eq!(started, 2);
    for (event, is_due_still) in [(was_due, true), (to_come, false)] {
        let is_ongoing_and_due: (bool, bool) = sqlx::query_as(
            r#"SELECT "currentScheduledMaintenanceStateId" = $2,
                      "nextSubscriberNotificationBeforeTheEventAt" IS NOT NULL
               FROM "ScheduledMaintenance" WHERE "_id" = $1"#,
        )
        .bind(event)
        .bind(p.maint_ongoing)
        .fetch_one(pool)
        .await?;
        assert_eq!(is_ongoing_and_due, (true, is_due_still));
    }
    Ok(())
}

#[test]
fn a_template_whose_first_event_ends_before_it_starts_still_makes_its_events_pg() -> TestResult {
    on_a_deep_stack(a_template_whose_first_event_ends_before_it_starts_still_makes_its_events)
}

/// Nobody can save such a template any more (#17755). One from before goes on: its events are
/// made, and are over as they start.
async fn a_template_whose_first_event_ends_before_it_starts_still_makes_its_events() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let pool = &pool;
    ensure_ou_jobs_table(pool).await?;
    let p = seed_project(pool).await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceTemplate"
               ("version", "projectId", "templateName", "title", "slug", "isRecurringEvent",
                "recurringInterval", "firstEventScheduledAt", "firstEventStartsAt",
                "firstEventEndsAt", "scheduleNextEventAt")
           VALUES (1, $1, 'Patch', 'Patch', 'patch', TRUE,
                   '{"_type":"Recurring","value":{"intervalType":"Week","intervalCount":1}}',
                   NOW() - INTERVAL '1 minute', NOW() + INTERVAL '3 hours',
                   NOW() + INTERVAL '2 hours', NOW() - INTERVAL '1 minute')"#,
    )
    .bind(p.project_id)
    .execute(pool)
    .await?;

    let deps = build_executor_deps(pool, build_service(pool)?);
    let made = run_domain_job(&deps, "ScheduledMaintenance:ScheduleRecurringEvents").await?;
    assert_eq!(made, 1);
    let is_over_as_it_starts: bool = sqlx::query_scalar(
        r#"SELECT "startsAt" > NOW() AND "endsAt" = "startsAt"
           FROM "ScheduledMaintenance" WHERE "projectId" = $1"#,
    )
    .bind(p.project_id)
    .fetch_one(pool)
    .await?;
    assert!(is_over_as_it_starts);
    Ok(())
}
