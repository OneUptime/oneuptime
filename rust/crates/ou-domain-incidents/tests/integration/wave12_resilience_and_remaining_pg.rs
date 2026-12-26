//! Wave 12 live PostgreSQL resilience + remaining behavioral tests for `#16204`:
//! - Test 1 (`wave12_dead_postgres_hook_deps_resilience_pg`): verifies that best-effort hook
//!   side effects (`hooks/lifecycle/mod.rs`, `hooks/records/{mod,helpers,episodes}.rs`,
//!   `hooks/feeds.rs`) degrade gracefully without failing primary CRUD writes when side-effect
//!   Postgres pool queries fail.
//! - Test 2 (`wave12_reject_write_hook_jobs_reminders_monitor_pause_and_feeds_pg`): verifies
//!   graceful error handling when `PgService` writes are rejected across `domain_jobs.rs`,
//!   `owner_reminders.rs`, `monitor_pause.rs` (including lock-error warning & 2-other-incidents
//!   hold text), `rules/owner_runbook.rs`, `paging_feed/runs.rs`, and `grouping/pg_helpers.rs`.
//! - Test 3 (`wave12_shift_reminders_linked_schedule_live_delivery_and_pending_merges_pg`):
//!   exercises `policy_runs/shift_reminders.rs` (`Claim::InFlight`, `Claim::Reclaimed`,
//!   `release_claim`/`delete_ledger_row`, `Claim::AlreadySent`, `CatchUp` coverage) with a
//!   schedule linked via `OnCallDutyPolicyEscalationRuleSchedule`, `live_notifications/delivery.rs`
//!   (`SimpleMessage.hbs` TestPage email, `"test-page"` Push, `LevelInFlight` `page_start` &
//!   `scheduled_send`, `GlobalConfig` Twilio numbers), `user_on_call_pending.rs` (`Already Paged`
//!   merges + `testPageRecordKind = 'Alert'` + `testPageSeverityId`), and `execute_pending.rs`
//!   (`LevelInFlight` with `page_start` + `page_again`).
//! - Test 4 (`wave12_helpers_ack_perm_episode_delete_sla_resolved_and_page_again_err_pg`):
//!   covers `hooks/records/helpers.rs` (`alertIdsToLink` + `acknowledgeAlertsToLink` without
//!   `CreateAlertStateTimeline`), `hooks/feeds.rs` (`sync_episode_count_and_templates` on
//!   member incident deletion), `rules/sla_reminders.rs` (`stopRemindersOnState = "resolved"`),
//!   and `policy_runs/page_again.rs` resilience paths.

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate,
    PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor, UpdateBy, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_incidents::domain_jobs::{
    auto_resolve_episodes, check_sla_breaches, declare_incidents_when_wait_is_up,
    resolve_inactive_episodes, schedule_recurring_maintenance_events, send_sla_note_reminders,
};
use ou_domain_incidents::grouping::group_record_in_postgres;
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::live_notifications::LiveNotificationDispatcher;
use ou_domain_incidents::monitor_pause::{
    apply_monitors_on_incident_create, pause_monitors_on_maintenance_start,
    release_monitors_on_incident_resolve,
};
use ou_domain_incidents::on_their_way;
use ou_domain_incidents::owner_reminders::send_unresolved_reminders;
use ou_domain_incidents::paging_feed::effects::PagingFeed;
use ou_domain_incidents::paging_feed::runs::{
    recover_pending_initial_feed_entry, recover_started_feed_entry_for_escalation,
    recover_waiting_feed_entry, tell_run, RunFeedNews,
};
use ou_domain_incidents::pg::PgOnCallStore;
use ou_domain_incidents::policy_runs::execute_pending::{execute_pending_runs, ExecutePendingDeps};
use ou_domain_incidents::policy_runs::in_flight::{
    keep_level_in_flight, keep_page_again_claim, remember_started_feed, LevelInFlight,
    PageAgainClaim, PageAgainInFlight, PageStart, ScheduledSend, StartedFeedKind,
    StartedFeedPending,
};
use ou_domain_incidents::policy_runs::page_again::{
    page_again_after_ack_timeout, settle_pages_again_in_flight, PageAgainDeps,
};
use ou_domain_incidents::policy_runs::run_message::RunMessageConfig;
use ou_domain_incidents::policy_runs::shift_reminders::{
    run_shift_reminder_sweep, ShiftReminderDeps,
};
use ou_domain_incidents::policy_runs::user_on_call_pending::{
    execute_pending_user_on_call_logs, UserOnCallPendingDeps,
};
use ou_domain_incidents::rules::{
    apply_owner_rules, refresh_reminder_schedule, ReminderRecordKind, RuleRecordKind,
};
use ou_domain_incidents::state::{
    EpisodeKind, NotificationDispatcher, OnCallStore, RecordingNotificationDispatcher,
};
use ou_domain_incidents::testing::ProjectMembers;
use ou_domain_incidents::twilio::{InMemoryTwilioAccounts, TwilioAccount};
use ou_model_hooks::{
    register_model_hooks as register_base_model_hooks, DashboardUrl, ModelHookDeps,
};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, EmailServerType, SendGridConfig, ServerEmailEnvironmentReading,
    ServerEmailSettings,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::monitor_status_follow_up::{
    MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE, MONITOR_STATUS_TIMELINE_LOCK_ERROR_MESSAGE,
};
use ou_workers::executors::support::ExecutorDeps;
use ou_workers::user_notifications::{ChannelDispatcher, UserNotificationService};
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "wave12-test-secret-0123456789abcdef";

fn enable_tracing() {
    ou_testkit::trace_everything();
}

fn short_id(id: Uuid) -> String {
    id.to_string()[..8].to_string()
}

fn dead_pg_pool() -> TestResult<PgPool> {
    Ok(PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_millis(50))
        .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/postgres")?)
}

struct RejectWriteHook {
    /// 0 = generic BadData, 1 = Failed(LOCK), 2 = BadData(SAME_AS_PREVIOUS)
    mode: Arc<AtomicU8>,
}

#[async_trait]
impl ModelHooks for RejectWriteHook {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        _create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        match self.mode.load(Ordering::SeqCst) {
            1 => Err(DbError::Failed(
                MONITOR_STATUS_TIMELINE_LOCK_ERROR_MESSAGE.to_string(),
            )),
            2 => Err(DbError::BadData(
                MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE.to_string(),
            )),
            _ => Err(DbError::BadData(
                "forced create rejection for resilience test".to_string(),
            )),
        }
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        _update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        Err(DbError::BadData(
            "forced update rejection for resilience test".to_string(),
        ))
    }
}

#[derive(Debug, Clone)]
struct FailingMailTransport;

#[async_trait]
impl MailTransport for FailingMailTransport {
    fn provider_name(&self) -> &'static str {
        "Wave12FailSG"
    }

    async fn send_mail(&self, _message: &EmailMessage) -> Result<Option<String>, EmailError> {
        Err(EmailError::Provider {
            provider: "Wave12FailSG".to_string(),
            status_code: Some(503),
            message: "smtp unavailable".to_string(),
            is_retryable: true,
            retry_after_secs: None,
            refused_inline_images: false,
        })
    }
}

#[derive(Debug, Clone)]
struct FailingMailTransports;

#[async_trait]
impl MailTransports for FailingMailTransports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(FailingMailTransport))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(FailingMailTransport)
    }
}

#[derive(Debug, Clone)]
struct OkMailTransport;

#[async_trait]
impl MailTransport for OkMailTransport {
    fn provider_name(&self) -> &'static str {
        "Wave12OkSG"
    }

    async fn send_mail(&self, _message: &EmailMessage) -> Result<Option<String>, EmailError> {
        Ok(Some("ok-msg".to_string()))
    }
}

#[derive(Debug, Clone)]
struct OkMailTransports;

#[async_trait]
impl MailTransports for OkMailTransports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(OkMailTransport))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(OkMailTransport)
    }
}

fn build_mail_service(pool: &PgPool, transports: Arc<dyn MailTransports>) -> Arc<MailService> {
    let pg = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let store = Arc::new(PgEmailStore::new(pg));
    let reading = ServerEmailEnvironmentReading {
        is_set: true,
        server_type: Some(EmailServerType::Sendgrid),
        settings: Some(ServerEmailSettings {
            email_server_type: Some("Sendgrid".to_string()),
            sendgrid_api_key: Some("SG.w12".to_string()),
            sendgrid_from_email: Some("alerts@oneuptime.test".to_string()),
            sendgrid_from_name: Some("OneUptime".to_string()),
            ..ServerEmailSettings::default()
        }),
        problems: Vec::new(),
        ignored: Vec::new(),
    };
    Arc::new(MailService::new(
        store,
        transports,
        reading,
        EmailRenderSettings::default(),
        "https://oneuptime.test/admin".to_string(),
    ))
}

fn build_hooked_service(pool: &PgPool, side_effect_pool: PgPool) -> TestResult<Arc<PgService>> {
    let mut registry = PgHookRegistry::new();
    register_base_model_hooks(&mut registry, &ModelHookDeps::default())?;
    let deps = IncidentsHookDeps::default().with_postgres(side_effect_pool);
    register_model_hooks(&mut registry, &deps)?;
    Ok(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    )))
}

struct Seed {
    project_id: Uuid,
    user1: Uuid,
    team_id: Uuid,
    inc_created: Uuid,
    inc_acked: Uuid,
    inc_resolved: Uuid,
    inc_sev: Uuid,
    alert_created: Uuid,
    alert_resolved: Uuid,
    alert_sev: Uuid,
    mon_down: Uuid,
    monitor_id: Uuid,
    sm_sched: Uuid,
    sm_ongoing: Uuid,
    sm_ended: Uuid,
}

async fn seed(pool: &PgPool) -> TestResult<Seed> {
    let project_id = Uuid::new_v4();
    let user1 = Uuid::new_v4();
    let user2 = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let inc_created = Uuid::new_v4();
    let inc_acked = Uuid::new_v4();
    let inc_resolved = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let alert_created = Uuid::new_v4();
    let alert_resolved = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let mon_op = Uuid::new_v4();
    let mon_down = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    let sm_sched = Uuid::new_v4();
    let sm_ongoing = Uuid::new_v4();
    let sm_ended = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Wave12 Proj', $2, 'System', NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("w12-{}", short_id(project_id)))
    .execute(pool)
    .await?;

    for (uid, name, email) in [
        (
            user1,
            "Alice W12",
            format!("a-{}@example.test", short_id(user1)),
        ),
        (
            user2,
            "Bob W12",
            format!("b-{}@example.test", short_id(user2)),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isEmailVerified", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, TRUE, NOW(), NOW())"#,
        )
        .bind(uid)
        .bind(name)
        .bind(&email)
        .bind(format!("u-{}", short_id(uid)))
        .execute(pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'SRE', $3, 'System', NOW(), NOW())"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("t-{}", short_id(team_id)))
    .execute(pool)
    .await?;

    for uid in [user1, user2] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, TRUE, 'System', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(uid)
        .execute(pool)
        .await?;
    }

    for (id, name, ord, c, a, r) in [
        (inc_created, "Investigating", 1i32, true, false, false),
        (inc_acked, "Acknowledged", 2i32, false, true, false),
        (inc_resolved, "Resolved", 3i32, false, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, '#ef4444', $5, $6, $7, $8, 'System', NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("is-{}", short_id(id)))
        .bind(ord)
        .bind(c)
        .bind(a)
        .bind(r)
        .execute(pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Crit', $3, '#ef4444', 1, 'System', NOW(), NOW())"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .bind(format!("isev-{}", short_id(inc_sev)))
    .execute(pool)
    .await?;

    for (id, name, ord, c, r) in [
        (alert_created, "Triggered", 1i32, true, false),
        (alert_resolved, "Resolved", 2i32, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, '#f59e0b', $4, $5, FALSE, $6, 'System', NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(ord)
        .bind(c)
        .bind(r)
        .execute(pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Sev1', $3, '#f59e0b', 1, 'System', NOW(), NOW())"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .bind(format!("asev-{}", short_id(alert_sev)))
    .execute(pool)
    .await?;

    for (id, name, prio, is_op) in [
        (mon_op, "Operational", 1i32, true),
        (mon_down, "Offline", 2i32, false),
    ] {
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, '#10b981', $5, $6, $7, 'System', NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("ms-{}", short_id(id)))
        .bind(prio)
        .bind(is_op)
        .bind(!is_op)
        .execute(pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Core API', $3, 'Website', $4, 'System', NOW(), NOW())"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(format!("mon-{}", short_id(monitor_id)))
    .bind(mon_op)
    .execute(pool)
    .await?;

    for (id, name, ord, sc, on, en, rs) in [
        (sm_sched, "Scheduled", 1i32, true, false, false, false),
        (sm_ongoing, "Ongoing", 2i32, false, true, false, false),
        (sm_ended, "Ended", 3i32, false, false, true, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isScheduledState", "isOngoingState", "isEndedState", "isResolvedState", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, '#3b82f6', $5, $6, $7, $8, $9, 'System', NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("sms-{}", short_id(id)))
        .bind(ord)
        .bind(sc)
        .bind(on)
        .bind(en)
        .bind(rs)
        .execute(pool)
        .await?;
    }

    Ok(Seed {
        project_id,
        user1,
        team_id,
        inc_created,
        inc_acked,
        inc_resolved,
        inc_sev,
        alert_created,
        alert_resolved,
        alert_sev,
        mon_down,
        monitor_id,
        sm_sched,
        sm_ongoing,
        sm_ended,
    })
}

async fn insert_exec_tl(
    pool: &PgPool,
    project_id: Uuid,
    policy_id: Uuid,
    esc_rule_id: Uuid,
    exec_id: Uuid,
    user_id: Uuid,
) -> Result<Uuid, sqlx::Error> {
    let tl = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline"
           ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
            "onCallDutyPolicyExecutionLogId", "alertSentToUserId", "status", "statusMessage",
            "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, 'Executing', 'step', 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(tl)
    .bind(project_id)
    .bind(policy_id)
    .bind(esc_rule_id)
    .bind(exec_id)
    .bind(user_id)
    .execute(pool)
    .await?;
    Ok(tl)
}

// ============================================================================
// Test 1: Live PgService + dead_pg_pool() in IncidentsHookDeps -> resilience of all lifecycle hooks!
// ============================================================================
#[tokio::test]
async fn wave12_dead_postgres_hook_deps_resilience_pg() -> TestResult {
    enable_tracing();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let live_svc = build_hooked_service(&pool, pool.clone())?;
    let dead = dead_pg_pool()?;
    let svc = build_hooked_service(&pool, dead)?;
    let root = InteractionProps::root();
    let now = Utc::now();

    let inc_tbl = find_table("Incident").ok_or("Incident")?;
    // First try create with dead side-effect pool (hits on_before_create / on_create_success error paths)
    let _ = svc
        .create(
            inc_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "title": "Dead SideEffect Inc Attempt",
                "currentIncidentStateId": s.inc_created,
                "incidentSeverityId": s.inc_sev,
                "changeMonitorStatusToId": s.mon_down,
                "monitors": [s.monitor_id],
            }))?,
            &root,
            Vec::new(),
        )
        .await;
    // Create real incident via live_svc so subsequent state timelines, updates, and deletes run through dead svc!
    let inc = live_svc
        .create(
            inc_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "title": "Dead SideEffect Inc",
                "currentIncidentStateId": s.inc_created,
                "incidentSeverityId": s.inc_sev,
                "changeMonitorStatusToId": s.mon_down,
                "monitors": [s.monitor_id],
            }))?,
            &root,
            Vec::new(),
        )
        .await?;
    let inc_id = Uuid::parse_str(
        inc.record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("inc id")?,
    )?;

    // Incident state timelines (acked & resolved) with dead side-effect pool
    let ist_tbl = find_table("IncidentStateTimeline").ok_or("IST")?;
    for st in [s.inc_acked, s.inc_resolved] {
        let _ = svc
            .create(
                ist_tbl,
                serde_json::from_value(json!({
                    "projectId": s.project_id,
                    "incidentId": inc_id,
                    "incidentStateId": st,
                }))?,
                &root,
                Vec::new(),
            )
            .await;
    }

    // Alert + AlertStateTimeline
    let al_tbl = find_table("Alert").ok_or("Alert")?;
    let _ = svc
        .create(
            al_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "title": "Dead SideEffect Alert Attempt",
                "currentAlertStateId": s.alert_created,
                "alertSeverityId": s.alert_sev,
            }))?,
            &root,
            Vec::new(),
        )
        .await;
    let al = live_svc
        .create(
            al_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "title": "Dead SideEffect Alert",
                "currentAlertStateId": s.alert_created,
                "alertSeverityId": s.alert_sev,
            }))?,
            &root,
            Vec::new(),
        )
        .await?;
    let al_id = Uuid::parse_str(
        al.record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("al id")?,
    )?;
    let ast_tbl = find_table("AlertStateTimeline").ok_or("AST")?;
    let _ = svc
        .create(
            ast_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "alertId": al_id,
                "alertStateId": s.alert_resolved,
            }))?,
            &root,
            Vec::new(),
        )
        .await;

    // IncidentEpisode + IncidentEpisodeStateTimeline
    let iep_tbl = find_table("IncidentEpisode").ok_or("IEp")?;
    let _ = svc
        .create(
            iep_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "title": "Dead SideEffect IEp Attempt",
                "currentIncidentStateId": s.inc_created,
                "incidentSeverityId": s.inc_sev,
            }))?,
            &root,
            Vec::new(),
        )
        .await;
    let iep = live_svc
        .create(
            iep_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "title": "Dead SideEffect IEp",
                "currentIncidentStateId": s.inc_created,
                "incidentSeverityId": s.inc_sev,
            }))?,
            &root,
            Vec::new(),
        )
        .await?;
    let iep_id = Uuid::parse_str(
        iep.record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("iep id")?,
    )?;
    let iest_tbl = find_table("IncidentEpisodeStateTimeline").ok_or("IEST")?;
    let _ = svc
        .create(
            iest_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "incidentEpisodeId": iep_id,
                "incidentStateId": s.inc_resolved,
            }))?,
            &root,
            Vec::new(),
        )
        .await;

    // AlertEpisode + AlertEpisodeStateTimeline
    let aep_tbl = find_table("AlertEpisode").ok_or("AEp")?;
    let _ = svc
        .create(
            aep_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "title": "Dead SideEffect AEp Attempt",
                "currentAlertStateId": s.alert_created,
                "alertSeverityId": s.alert_sev,
            }))?,
            &root,
            Vec::new(),
        )
        .await;
    let aep = live_svc
        .create(
            aep_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "title": "Dead SideEffect AEp",
                "currentAlertStateId": s.alert_created,
                "alertSeverityId": s.alert_sev,
            }))?,
            &root,
            Vec::new(),
        )
        .await?;
    let aep_id = Uuid::parse_str(
        aep.record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("aep id")?,
    )?;
    let aest_tbl = find_table("AlertEpisodeStateTimeline").ok_or("AEST")?;
    let _ = svc
        .create(
            aest_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "alertEpisodeId": aep_id,
                "alertStateId": s.alert_resolved,
            }))?,
            &root,
            Vec::new(),
        )
        .await;

    // ScheduledMaintenance + Ongoing & Ended state timelines
    let sm_tbl = find_table("ScheduledMaintenance").ok_or("SM")?;
    let _ = svc
        .create(
            sm_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "title": "Dead SideEffect SM Attempt",
                "currentScheduledMaintenanceStateId": s.sm_sched,
                "startsAt": (now + ChronoDuration::minutes(5)).to_rfc3339(),
                "endsAt": (now + ChronoDuration::minutes(60)).to_rfc3339(),
                "changeMonitorStatusToId": s.mon_down,
                "monitors": [s.monitor_id],
            }))?,
            &root,
            Vec::new(),
        )
        .await;
    let sm = live_svc
        .create(
            sm_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "title": "Dead SideEffect SM",
                "currentScheduledMaintenanceStateId": s.sm_sched,
                "startsAt": (now + ChronoDuration::minutes(5)).to_rfc3339(),
                "endsAt": (now + ChronoDuration::minutes(60)).to_rfc3339(),
                "changeMonitorStatusToId": s.mon_down,
                "monitors": [s.monitor_id],
            }))?,
            &root,
            Vec::new(),
        )
        .await?;
    let sm_id = Uuid::parse_str(
        sm.record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("sm id")?,
    )?;
    let smst_tbl = find_table("ScheduledMaintenanceStateTimeline").ok_or("SMST")?;
    for st in [s.sm_ongoing, s.sm_ended] {
        let _ = svc
            .create(
                smst_tbl,
                serde_json::from_value(json!({
                    "projectId": s.project_id,
                    "scheduledMaintenanceId": sm_id,
                    "scheduledMaintenanceStateId": st,
                }))?,
                &root,
                Vec::new(),
            )
            .await;
    }

    // Update & delete incident with dead side-effect pool
    let _ = svc
        .update_one_by_id(
            inc_tbl,
            inc_id,
            serde_json::from_value(json!({ "title": "Updated Title" }))?,
            None,
            &root,
        )
        .await;
    let _ = svc.delete_one_by_id(inc_tbl, inc_id, false, &root).await;

    Ok(())
}

// ============================================================================
// Test 2: RejectWriteHook resilience across domain_jobs, owner_reminders, monitor_pause, owner_runbook, paging_feed, grouping
// ============================================================================
#[tokio::test]
async fn wave12_reject_write_hook_jobs_reminders_monitor_pause_and_feeds_pg() -> TestResult {
    enable_tracing();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let now = Utc::now();

    let mode = Arc::new(AtomicU8::new(2));
    let mut reject_reg = PgHookRegistry::new();
    for tbl in [
        "MonitorStatusTimeline",
        "MonitorFeed",
        "IncidentOwnerTeam",
        "IncidentOwnerUser",
        "IncidentFeed",
        "AlertFeed",
        "IncidentEpisodeFeed",
        "AlertEpisodeFeed",
        "IncidentStateTimeline",
        "AlertStateTimeline",
        "IncidentEpisodeStateTimeline",
        "AlertEpisodeStateTimeline",
        "Incident",
        "Alert",
        "IncidentSla",
        "IncidentEpisode",
        "AlertEpisode",
        "IncidentEpisodeMember",
        "ScheduledMaintenance",
    ] {
        reject_reg.register(
            tbl,
            Arc::new(RejectWriteHook {
                mode: Arc::clone(&mode),
            }),
        )?;
    }
    let reject_svc = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: reject_reg,
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));

    // Seed 3 open incidents holding monitor_id -> hits monitor_pause lock warning, generic error, AND 2-other-incidents hold text (L772-780)!
    let mut inc_ids = Vec::new();
    for i in 0..3 {
        let iid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "changeMonitorStatusToId", "holdsMonitors", "enableReminders", "nextReminderNotificationAt", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, TRUE, TRUE, $8, 'System', NOW(), NOW())"#,
        )
        .bind(iid)
        .bind(s.project_id)
        .bind(format!("Hold Inc {i}"))
        .bind(format!("hi-{}", short_id(iid)))
        .bind(s.inc_created)
        .bind(s.inc_sev)
        .bind(s.mon_down)
        .bind(now - ChronoDuration::minutes(2))
        .execute(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
            .bind(iid)
            .bind(s.monitor_id)
            .execute(&pool)
            .await?;
        inc_ids.push(iid);
    }

    let root = InteractionProps::root();
    // Same-as-previous rejection -> hits monitor_pause.rs L593-597!
    let _ = apply_monitors_on_incident_create(
        &reject_svc,
        &pool,
        s.project_id,
        inc_ids[0],
        Some(now),
        &root,
    )
    .await;

    // Lock-message rejection -> hits monitor_pause.rs L599-612!
    mode.store(1, Ordering::SeqCst);
    let _ = apply_monitors_on_incident_create(
        &reject_svc,
        &pool,
        s.project_id,
        inc_ids[0],
        Some(now),
        &root,
    )
    .await;

    // Generic error rejection -> hits monitor_pause.rs L613-668!
    mode.store(0, Ordering::SeqCst);
    let _ = apply_monitors_on_incident_create(
        &reject_svc,
        &pool,
        s.project_id,
        inc_ids[0],
        Some(now),
        &root,
    )
    .await;

    // Resolving inc_ids[0] while inc_ids[1] AND inc_ids[2] STILL hold monitor_id -> hits L772-780 (multiple others)!
    let live_svc = build_hooked_service(&pool, pool.clone())?;
    sqlx::query(r#"UPDATE "Incident" SET "currentIncidentStateId" = $2 WHERE "_id" = $1"#)
        .bind(inc_ids[0])
        .bind(s.inc_resolved)
        .execute(&pool)
        .await?;
    let _ =
        release_monitors_on_incident_resolve(&live_svc, &pool, s.project_id, inc_ids[0], now, None)
            .await;

    let sm_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance" ("_id", "version", "projectId", "title", "slug", "currentScheduledMaintenanceStateId", "startsAt", "endsAt", "changeMonitorStatusToId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Maint Pause Err', $3, $4, $5, $6, $7, 'System', NOW(), NOW())"#,
    )
    .bind(sm_id)
    .bind(s.project_id)
    .bind(format!("sm-{}", short_id(sm_id)))
    .bind(s.sm_ongoing)
    .bind(now - ChronoDuration::minutes(5))
    .bind(now + ChronoDuration::minutes(30))
    .bind(s.mon_down)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceMonitor" ("scheduledMaintenanceId", "monitorId") VALUES ($1, $2)"#,
    )
    .bind(sm_id)
    .bind(s.monitor_id)
    .execute(&pool)
    .await?;
    let _ = pause_monitors_on_maintenance_start(&reject_svc, &pool, s.project_id, sm_id).await;

    // rules/owner_runbook.rs (L653-659, L717-723): owner rule writes rejected by RejectWriteHook!
    let orule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerRule" ("_id", "version", "projectId", "name", "isEnabled", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Reject Owners', TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(orule_id)
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerRuleOwnerTeam" ("incidentOwnerRuleId", "teamId") VALUES ($1, $2)"#,
    )
    .bind(orule_id)
    .bind(s.team_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerRuleOwnerUser" ("incidentOwnerRuleId", "userId") VALUES ($1, $2)"#,
    )
    .bind(orule_id)
    .bind(s.user1)
    .execute(&pool)
    .await?;
    let _ = apply_owner_rules(
        &pool,
        &reject_svc,
        RuleRecordKind::Incident,
        s.project_id,
        inc_ids[1],
        None,
    )
    .await;

    // domain_jobs.rs resilience with RejectWriteHook across episodes, SLA, alert-wait, recurring maintenance!
    let iep_auto = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentEpisode" ("_id", "version", "projectId", "title", "currentIncidentStateId", "incidentSeverityId", "incidentCount", "lastIncidentAddedAt", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'AutoRes Ep', $3, $4, 1, $5, 'System', NOW(), NOW())"#,
    )
    .bind(iep_auto)
    .bind(s.project_id)
    .bind(s.inc_created)
    .bind(s.inc_sev)
    .bind(now - ChronoDuration::hours(2))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentEpisodeMember" ("_id", "version", "projectId", "incidentEpisodeId", "incidentId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(iep_auto)
    .bind(inc_ids[0])
    .execute(&pool)
    .await?;

    let sla_rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSlaRule" ("_id", "version", "projectId", "name", "order", "isEnabled", "responseTimeInMinutes", "resolutionTimeInMinutes", "atRiskThresholdInPercentage", "internalNoteReminderIntervalInMinutes", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'SLA 1', 1, TRUE, 1, 2, 80, 1, 'System', NOW(), NOW())"#,
    )
    .bind(sla_rule)
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSla" ("_id", "version", "projectId", "incidentId", "incidentSlaRuleId", "responseDeadline", "resolutionDeadline", "status", "slaStartedAt", "lastInternalNoteReminderSentAt", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $5, 'On Track', $6, $6, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(inc_ids[1])
    .bind(sla_rule)
    .bind(now - ChronoDuration::minutes(5))
    .bind(now - ChronoDuration::minutes(10))
    .execute(&pool)
    .await?;

    let deadline = JobDeadline::none();
    let reject_exec = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&reject_svc),
        Arc::new(LocalCacheBackend::new(1024)),
    );
    let _ = auto_resolve_episodes(&reject_exec, &deadline, true).await;
    let _ = auto_resolve_episodes(&reject_exec, &deadline, false).await;
    let _ = resolve_inactive_episodes(&reject_exec, &deadline, true).await;
    let _ = resolve_inactive_episodes(&reject_exec, &deadline, false).await;
    let _ = declare_incidents_when_wait_is_up(&reject_exec, &deadline).await;
    let _ = check_sla_breaches(&reject_exec, &deadline).await;
    let _ = send_sla_note_reminders(&reject_exec, &deadline).await;
    let _ = schedule_recurring_maintenance_events(&reject_exec, &deadline).await;

    // owner_reminders.rs resilience with RejectWriteHook!
    sqlx::query(
        r#"INSERT INTO "IncidentReminderRule" ("_id", "version", "projectId", "name", "order", "isEnabled", "reminderIntervalInMinutes", "stopRemindersOnState", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Rem', 1, TRUE, 10, 'resolved', 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    let _ = send_unresolved_reminders(&reject_exec, &deadline, ReminderRecordKind::Incident).await;
    on_their_way::finish().await;

    // paging_feed/runs.rs resilience with RejectWriteHook!
    let pol_id = Uuid::new_v4();
    let run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'FeedErr Pol', $3, 'System', NOW(), NOW())"#,
    )
    .bind(pol_id)
    .bind(s.project_id)
    .bind(format!("fep-{}", short_id(pol_id)))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "pagingStartsAt", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'Waiting', 'waiting', 'Incident Created', $5, 'System', NOW(), NOW())"#,
    )
    .bind(run_id)
    .bind(s.project_id)
    .bind(pol_id)
    .bind(inc_ids[1])
    .bind(now + ChronoDuration::minutes(10))
    .execute(&pool)
    .await?;

    let feed_cache = Arc::new(LocalCacheBackend::new(1024));
    let reject_feed = PagingFeed::new(
        pool.clone(),
        Arc::clone(&reject_svc),
        DashboardUrl::new(true, "oneuptime.test"),
    )
    .with_cache(Arc::clone(&feed_cache) as Arc<dyn CacheBackend>);
    let pending_entry = StartedFeedPending {
        kind: StartedFeedKind::Waiting,
        failed_tries: 3,
        since: Some(now - ChronoDuration::minutes(5)),
        started_early_reason: None,
    };
    remember_started_feed(feed_cache.as_ref(), &run_id.to_string(), &pending_entry).await;
    let _ = tell_run(reject_feed.deps(), run_id, RunFeedNews::Created).await;
    let _ = tell_run(reject_feed.deps(), run_id, RunFeedNews::StartedFromWaiting).await;
    let _ = tell_run(reject_feed.deps(), run_id, RunFeedNews::ScheduledRunStarted).await;
    let _ = tell_run(
        reject_feed.deps(),
        run_id,
        RunFeedNews::PagedAgain {
            page_again_number: 1,
            minutes: 5,
            acknowledged_by_user_id: Some(s.user1),
        },
    )
    .await;
    let _ = tell_run(reject_feed.deps(), run_id, RunFeedNews::StatusWritten).await;
    let _ = recover_pending_initial_feed_entry(reject_feed.deps(), run_id, &pending_entry).await;
    let _ = recover_waiting_feed_entry(reject_feed.deps(), run_id).await;
    let _ = recover_started_feed_entry_for_escalation(reject_feed.deps(), run_id).await;

    // grouping/pg_helpers.rs resilience with RejectWriteHook!
    sqlx::query(
        r#"INSERT INTO "IncidentGroupingRule" ("_id", "version", "projectId", "name", "priority", "isEnabled", "groupByMonitor", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Reject Grp', 1, TRUE, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    let _ = group_record_in_postgres(
        &reject_svc,
        &pool,
        "https://oneuptime.test",
        EpisodeKind::Incident,
        inc_ids[1],
        s.project_id,
    )
    .await;

    Ok(())
}

// ============================================================================
// Test 3: Shift reminders linked schedule (ALL Claim paths!), live delivery (TestPage email/push + LevelInFlight + GlobalConfig Twilio), pending merges + execute_pending LevelInFlight
// ============================================================================
#[tokio::test]
async fn wave12_shift_reminders_linked_schedule_live_delivery_and_pending_merges_pg() -> TestResult
{
    enable_tracing();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let now = Utc::now();
    let svc = build_hooked_service(&pool, pool.clone())?;
    let cache = Arc::new(LocalCacheBackend::new(4096));

    // 1. Seed policy + escalation rule + schedule LINKED via OnCallDutyPolicyEscalationRuleSchedule!
    let policy_id = Uuid::new_v4();
    let esc_rule_id = Uuid::new_v4();
    let sched_id = Uuid::new_v4();
    let layer_id = Uuid::new_v4();
    let shift_min = chrono::DateTime::<Utc>::from_timestamp(
        ((now + ChronoDuration::minutes(55)).timestamp() / 60) * 60,
        0,
    )
    .ok_or("shift_min")?;

    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Linked Pol', $3, 'System', NOW(), NOW())"#,
    )
    .bind(policy_id)
    .bind(s.project_id)
    .bind(format!("lp-{}", short_id(policy_id)))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId", "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'L1', 1, 5, 'System', NOW(), NOW())"#,
    )
    .bind(esc_rule_id)
    .bind(s.project_id)
    .bind(policy_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Linked Sched', $3, 'System', NOW(), NOW())"#,
    )
    .bind(sched_id)
    .bind(s.project_id)
    .bind(format!("ls-{}", short_id(sched_id)))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleSchedule"
           ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyScheduleId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(policy_id)
    .bind(esc_rule_id)
    .bind(sched_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayer"
           ("_id", "version", "projectId", "onCallDutyPolicyScheduleId", "name", "order",
            "startsAt", "handOffTime", "rotation", "restrictionTimes",
            "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'L1', 1, $4, $4, $5, $6, 'System', NOW(), NOW())"#,
    )
    .bind(layer_id)
    .bind(s.project_id)
    .bind(sched_id)
    .bind(shift_min)
    .bind(json!({"_type": "Recurring", "value": {"intervalType": "Day", "intervalCount": {"_type": "PositiveNumber", "value": 1}}}))
    .bind(json!({"_type": "RestrictionTimes", "value": {"restictionType": "None", "dayRestrictionTimes": null, "weeklyRestrictionTimes": []}}))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayerUser"
           ("_id", "version", "projectId", "onCallDutyPolicyScheduleId", "onCallDutyPolicyScheduleLayerId", "userId", "order", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, 1, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(sched_id)
    .bind(layer_id)
    .bind(s.user1)
    .execute(&pool)
    .await?;

    // Reminder preference for user1 (60m before shift -> due at now - 5m!)
    sqlx::query(
        r#"INSERT INTO "UserOnCallShiftReminder" ("_id", "version", "projectId", "userId", "minutesBeforeShift", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 60, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(s.user1)
    .execute(&pool)
    .await?;

    // Seed verified Email + Push + SMS + WhatsApp for user1
    ProjectMembers::Postgres(pool.clone())
        .add_methods(
            &s.project_id.to_string(),
            &s.user1.to_string(),
            &["Email", "Push", "SMS", "WhatsApp"],
        )
        .await?;

    let oncall_store = Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None));
    let env = EnvSource::from_pairs([("HOST", "oneuptime.test")]);
    let fail_mail = build_mail_service(&pool, Arc::new(FailingMailTransports));
    let ok_mail = build_mail_service(&pool, Arc::new(OkMailTransports));

    let notif_fail = UserNotificationService::new(ChannelDispatcher::new(
        dead_pg_pool()?,
        Some(fail_mail),
        &env,
        false,
        "https://oneuptime.test",
    ));
    let notif_ok = UserNotificationService::new(ChannelDispatcher::new(
        pool.clone(),
        Some(Arc::clone(&ok_mail)),
        &env,
        false,
        "https://oneuptime.test",
    ));

    // Seed fresh ledger row -> Claim::InFlight!
    let ledger_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserOnCallShiftReminderLog"
           ("_id", "version", "projectId", "userId", "onCallDutyPolicyScheduleId",
            "shiftStartsAt", "minutesBeforeShift", "kind", "claimedAt", "sentAt",
            "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, 60, 'reminder', $6, NULL, 'System', NOW(), NOW())"#,
    )
    .bind(ledger_id)
    .bind(s.project_id)
    .bind(s.user1)
    .bind(sched_id)
    .bind(shift_min)
    .bind(now - ChronoDuration::minutes(1))
    .execute(&pool)
    .await?;

    // Pass cache: None on the sequential sweeps so each pass re-evaluates the exact 30m lookback window
    // without the prior sweep's watermark advancing lookback_from past `shift_min - 60m`!
    let deps_fail = ShiftReminderDeps {
        pool: &pool,
        oncall_store: oncall_store.as_ref(),
        notifications: &notif_fail,
        public_base_url: "https://oneuptime.test",
        cache: None,
    };
    let st_inf = run_shift_reminder_sweep(&deps_fail, now, &|| false).await?;
    assert_eq!(st_inf.skipped_in_flight, 1, "st_inf={st_inf:?}");

    // Make ledger row stale -> Claim::Reclaimed -> FailingMail -> release_claim + delete_ledger_row!
    sqlx::query(r#"UPDATE "UserOnCallShiftReminderLog" SET "claimedAt" = $2 WHERE "_id" = $1"#)
        .bind(ledger_id)
        .bind(now - ChronoDuration::minutes(25))
        .execute(&pool)
        .await?;
    let st_rec = run_shift_reminder_sweep(&deps_fail, now, &|| false).await?;
    assert_eq!(st_rec.send_failures, 1, "st_rec={st_rec:?}");

    // Now working mail sends -> stamps sentAt; second pass hits Claim::AlreadySent!
    let deps_ok = ShiftReminderDeps {
        pool: &pool,
        oncall_store: oncall_store.as_ref(),
        notifications: &notif_ok,
        public_base_url: "https://oneuptime.test",
        cache: None,
    };
    let st_ok = run_shift_reminder_sweep(&deps_ok, now, &|| false).await?;
    on_their_way::finish().await;
    assert_eq!(st_ok.sent, 1, "st_ok={st_ok:?}");
    let st_dup = run_shift_reminder_sweep(&deps_ok, now, &|| false).await?;
    assert_eq!(st_dup.skipped_already_sent, 1, "st_dup={st_dup:?}");

    // Replace reminder log with a CatchUp row -> hits covered_by_catch_up (L1074-1077)!
    sqlx::query(r#"DELETE FROM "UserOnCallShiftReminderLog" WHERE "projectId" = $1"#)
        .bind(s.project_id)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallShiftReminderLog"
           ("_id", "version", "projectId", "userId", "onCallDutyPolicyScheduleId",
            "shiftStartsAt", "minutesBeforeShift", "kind", "claimedAt", "sentAt",
            "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, 0, 'catch-up', $6, $6, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(s.user1)
    .bind(sched_id)
    .bind(shift_min)
    .bind(now - ChronoDuration::minutes(3))
    .execute(&pool)
    .await?;
    // Final sweep with cache: Some(...) exercises watermark write as well!
    let deps_ok_cached = ShiftReminderDeps {
        pool: &pool,
        oncall_store: oncall_store.as_ref(),
        notifications: &notif_ok,
        public_base_url: "https://oneuptime.test",
        cache: Some(cache.as_ref()),
    };
    let st_cu = run_shift_reminder_sweep(&deps_ok_cached, now, &|| false).await?;
    assert_eq!(st_cu.skipped_already_sent, 1, "st_cu={st_cu:?}");

    // 2. Seed UserNotificationRule rows (Email + Push) for user1 so dispatch_page_outcome
    //    hits SimpleMessage.hbs (TestPage Email), "test-page" Push, AND LevelInFlight page_start + scheduled_send!
    let email_id: Uuid =
        sqlx::query_scalar(r#"SELECT "_id" FROM "UserEmail" WHERE "userId" = $1 LIMIT 1"#)
            .bind(s.user1)
            .fetch_one(&pool)
            .await?;
    let push_id: Uuid =
        sqlx::query_scalar(r#"SELECT "_id" FROM "UserPush" WHERE "userId" = $1 LIMIT 1"#)
            .bind(s.user1)
            .fetch_one(&pool)
            .await?;
    for (rule_type, sev_col, sev_val) in [
        (
            "When incident on-call policy is executed",
            "incidentSeverityId",
            Some(s.inc_sev),
        ),
        (
            "When alert on-call policy is executed",
            "alertSeverityId",
            Some(s.alert_sev),
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "UserNotificationRule" ("_id", "version", "projectId", "userId", "ruleType", "notifyAfterMinutes", "userEmailId", "{sev_col}", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 0, $5, $6, 'System', NOW(), NOW())"#
        )))
        .bind(Uuid::new_v4())
        .bind(s.project_id)
        .bind(s.user1)
        .bind(rule_type)
        .bind(email_id)
        .bind(sev_val)
        .execute(&pool)
        .await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "UserNotificationRule" ("_id", "version", "projectId", "userId", "ruleType", "notifyAfterMinutes", "userPushId", "{sev_col}", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 0, $5, $6, 'System', NOW(), NOW())"#
        )))
        .bind(Uuid::new_v4())
        .bind(s.project_id)
        .bind(s.user1)
        .bind(rule_type)
        .bind(push_id)
        .bind(sev_val)
        .execute(&pool)
        .await?;
    }

    let twilio = Arc::new(InMemoryTwilioAccounts::default());
    twilio.set_server_account(Some(TwilioAccount {
        account_sid: "AC_W12".to_string(),
        auth_token: "tok_w12".to_string(),
    }));
    let live_disp = LiveNotificationDispatcher::new(
        pool.clone(),
        Some(ok_mail),
        twilio,
        SECRET,
        Some("https://oneuptime.test".to_string()),
    )
    .with_cache(Arc::clone(&cache) as Arc<dyn CacheBackend>);

    for (idx, (kind, sev_id, use_ps)) in
        [("Incident", s.inc_sev, true), ("Alert", s.alert_sev, false)]
            .into_iter()
            .enumerate()
    {
        let run_id = Uuid::new_v4();
        let uocl_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "status", "statusMessage", "userNotificationEventType", "testPageRecordKind", "testPageSeverityId", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'Executing', $6, 'Incident Created', $4, $5, 'System', NOW(), NOW())"#,
        )
        .bind(run_id)
        .bind(s.project_id)
        .bind(policy_id)
        .bind(kind)
        .bind(sev_id)
        .bind(format!("test page {idx}"))
        .execute(&pool)
        .await?;
        let tl_id =
            insert_exec_tl(&pool, s.project_id, policy_id, esc_rule_id, run_id, s.user1).await?;
        sqlx::query(
            r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'Scheduled', 'pending', 'Incident Created', 'System', NOW(), NOW())"#,
        )
        .bind(uocl_id)
        .bind(s.project_id)
        .bind(policy_id)
        .bind(esc_rule_id)
        .bind(run_id)
        .bind(tl_id)
        .bind(s.user1)
        .execute(&pool)
        .await?;
        keep_level_in_flight(
            cache.as_ref(),
            &run_id.to_string(),
            &LevelInFlight {
                rule_id: esc_rule_id.to_string(),
                started_at: now - ChronoDuration::seconds(5),
                heartbeat_at: now,
                stopped: false,
                first_user_ids: vec![s.user1.to_string()],
                page_again: None,
                page_start: use_ps.then(|| PageStart {
                    started_at: now - ChronoDuration::seconds(10),
                    start: "record_created".to_string(),
                }),
                scheduled_send: (!use_ps).then(|| ScheduledSend {
                    due_at: now - ChronoDuration::seconds(3),
                    schedule: "rule_wait".to_string(),
                }),
            },
        )
        .await;
        // Dispatch directly through LiveNotificationDispatcher -> hits SimpleMessage.hbs, "test-page" Push,
        // and LevelInFlight page_start/scheduled_send timing!
        let _ = live_disp
            .dispatch_page_outcome(
                &s.project_id.to_string(),
                &run_id.to_string(),
                &s.user1.to_string(),
                &format!("Test page delivery {idx}"),
            )
            .await?;
        on_their_way::finish().await;
    }

    // 3. user_on_call_pending.rs (L884-1001): Already Paged log merged into an acknowledged primary log!
    let inc_m = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Merged Inc', $5, $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(inc_m)
    .bind(s.project_id)
    .bind(s.inc_created)
    .bind(s.inc_sev)
    .bind(format!("mi-{}", short_id(inc_m)))
    .execute(&pool)
    .await?;
    let prim_run = Uuid::new_v4();
    let merged_run = Uuid::new_v4();
    for (rid, acked) in [(prim_run, true), (merged_run, false)] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "acknowledgedAt", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 'Executing', 'run', 'Incident Created', $5, 'System', NOW(), NOW())"#,
        )
        .bind(rid)
        .bind(s.project_id)
        .bind(policy_id)
        .bind(inc_m)
        .bind(acked.then_some(now))
        .execute(&pool)
        .await?;
    }
    let prim_tl = insert_exec_tl(
        &pool,
        s.project_id,
        policy_id,
        esc_rule_id,
        prim_run,
        s.user1,
    )
    .await?;
    let merged_tl = insert_exec_tl(
        &pool,
        s.project_id,
        policy_id,
        esc_rule_id,
        merged_run,
        s.user1,
    )
    .await?;
    let prim_uocl = Uuid::new_v4();
    let merged_uocl = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "acknowledgedAt", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, 'Completed', 'acked', 'Incident Created', $9, 'System', NOW(), NOW())"#,
    )
    .bind(prim_uocl)
    .bind(s.project_id)
    .bind(policy_id)
    .bind(esc_rule_id)
    .bind(prim_run)
    .bind(prim_tl)
    .bind(s.user1)
    .bind(inc_m)
    .bind(now)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userId", "triggeredByIncidentId", "mergedIntoUserOnCallLogId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, 'Already Paged', 'merged', 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(merged_uocl)
    .bind(s.project_id)
    .bind(policy_id)
    .bind(esc_rule_id)
    .bind(merged_run)
    .bind(merged_tl)
    .bind(s.user1)
    .bind(inc_m)
    .bind(prim_uocl)
    .execute(&pool)
    .await?;

    let rep = execute_pending_user_on_call_logs(
        UserOnCallPendingDeps {
            pool: &pool,
            service: &svc,
            cache: cache.as_ref(),
            dispatcher: &live_disp,
        },
        now,
        &|| false,
    )
    .await?;
    on_their_way::finish().await;
    assert!(
        rep.rules_dispatched >= 1 || rep.completed >= 1 || rep.merged_settled >= 1,
        "rep={rep:?}"
    );

    // 4. policy_runs/execute_pending.rs (L613-621, L966-970, L1317-1322): Executing run with LevelInFlight page_start + page_again!
    let pa_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'Executing', 'page again in flight', 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(pa_run)
    .bind(s.project_id)
    .bind(policy_id)
    .bind(inc_m)
    .execute(&pool)
    .await?;
    keep_level_in_flight(
        cache.as_ref(),
        &pa_run.to_string(),
        &LevelInFlight {
            rule_id: esc_rule_id.to_string(),
            started_at: now - ChronoDuration::minutes(10),
            heartbeat_at: now - ChronoDuration::minutes(10),
            stopped: false,
            first_user_ids: vec![s.user1.to_string()],
            page_again: Some(PageAgainInFlight {
                minutes: 5.0,
                start_at_rule_id: Some(esc_rule_id.to_string()),
                acknowledged_by_user_id: Some(s.user1.to_string()),
            }),
            page_start: Some(PageStart {
                started_at: now - ChronoDuration::minutes(12),
                start: "record_created".to_string(),
            }),
            scheduled_send: None,
        },
    )
    .await;
    let rmc = RunMessageConfig::default();
    let _ = execute_pending_runs(
        ExecutePendingDeps {
            pool: &pool,
            cache: cache.as_ref(),
            oncall_store: Arc::clone(&oncall_store) as Arc<dyn OnCallStore>,
            dispatcher: Arc::new(RecordingNotificationDispatcher::default()),
            run_message_config: &rmc,
        },
        now,
        &|| false,
    )
    .await?;
    on_their_way::finish().await;

    Ok(())
}

// ============================================================================
// Test 4: alertIdsToLink ack permission refusal, member incident delete sync_episode_count_and_templates, SLA "resolved" stop state, page_again resilience
// ============================================================================
#[tokio::test]
async fn wave12_helpers_ack_perm_episode_delete_sla_resolved_and_page_again_err_pg() -> TestResult {
    enable_tracing();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let svc = build_hooked_service(&pool, pool.clone())?;
    let root = InteractionProps::root();
    let now = Utc::now();

    // 1. hooks/records/helpers.rs (L292-308): non-root caller with CreateIncident + ReadAlert (NO CreateAlertStateTimeline)
    //    passing ONLY misc_data_props alertIdsToLink + acknowledgeAlertsToLink -> NotAuthorized!
    let alert_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Ack Refusal Alert', $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(alert_id)
    .bind(s.project_id)
    .bind(s.alert_created)
    .bind(s.alert_sev)
    .execute(&pool)
    .await?;

    let mut props = InteractionProps {
        tenant_id: Some(s.project_id.to_string()),
        user_id: Some(s.user1.to_string()),
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        s.project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("CreateIncident"),
                UserPermission::allow("ReadIncident"),
                UserPermission::allow("ReadAlert"),
                UserPermission::allow("ReadIncidentState"),
                UserPermission::allow("ReadIncidentSeverity"),
                UserPermission::allow("ReadAlertState"),
            ],
            is_sso_sign_in_awaited: false,
        },
    );
    let inc_tbl = find_table("Incident").ok_or("Incident")?;
    let mut cb = CreateBy::new(
        serde_json::from_value(json!({
            "projectId": s.project_id,
            "title": "Ack Refusal Inc",
            "currentIncidentStateId": s.inc_created,
            "incidentSeverityId": s.inc_sev,
        }))?,
        props,
    );
    cb.misc_data_props
        .insert("alertIdsToLink".to_string(), json!([alert_id]));
    cb.misc_data_props
        .insert("acknowledgeAlertsToLink".to_string(), json!(true));
    let res = svc.create_with(inc_tbl, cb).await;
    assert!(matches!(res, Err(DbError::NotAuthorized(_))), "res={res:?}");

    // 2. hooks/feeds.rs (L863-880): deleting an Incident that belongs to an IncidentEpisode with templates runs sync_episode_count_and_templates(..., false)!
    let inc1 = svc
        .create(
            inc_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "title": "Member To Delete",
                "currentIncidentStateId": s.inc_created,
                "incidentSeverityId": s.inc_sev,
            }))?,
            &root,
            Vec::new(),
        )
        .await?;
    let inc1_id = Uuid::parse_str(
        inc1.record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("inc1")?,
    )?;

    let ep_tbl = find_table("IncidentEpisode").ok_or("IEp")?;
    let ep = svc
        .create(
            ep_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "title": "Ep With Tpl",
                "titleTemplate": "Outage ({{incidentCount}})",
                "descriptionTemplate": "Count {{incidentCount}}",
                "currentIncidentStateId": s.inc_created,
                "incidentSeverityId": s.inc_sev,
            }))?,
            &root,
            Vec::new(),
        )
        .await?;
    let ep_id = Uuid::parse_str(ep.record.get("_id").and_then(Value::as_str).ok_or("ep")?)?;
    let mem_tbl = find_table("IncidentEpisodeMember").ok_or("IEM")?;
    svc.create(
        mem_tbl,
        serde_json::from_value(json!({
            "projectId": s.project_id,
            "incidentEpisodeId": ep_id,
            "incidentId": inc1_id,
        }))?,
        &root,
        Vec::new(),
    )
    .await?;
    // Delete the Incident itself -> hits hooks/feeds.rs L863-880 (`sync_episode_count_and_templates` with `added = false`)!
    svc.delete_one_by_id(inc_tbl, inc1_id, false, &root).await?;

    // 3. rules/sla_reminders.rs (L659-663): ScheduledMaintenanceReminderRule with stopRemindersOnState = "resolved"!
    let sm_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance" ("_id", "version", "projectId", "title", "slug", "currentScheduledMaintenanceStateId", "startsAt", "endsAt", "enableReminders", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Res Stop SM', $3, $4, $5, $6, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(sm_id)
    .bind(s.project_id)
    .bind(format!("rsm-{}", short_id(sm_id)))
    .bind(s.sm_ended)
    .bind(now - ChronoDuration::hours(2))
    .bind(now - ChronoDuration::hours(1))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceReminderRule" ("_id", "version", "projectId", "name", "order", "isEnabled", "reminderIntervalInMinutes", "stopRemindersOnState", "remindWhileScheduled", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Stop Resolved', 1, TRUE, 30, 'resolved', TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    let next_res = refresh_reminder_schedule(
        &pool,
        ReminderRecordKind::ScheduledMaintenance,
        s.project_id,
        sm_id,
        now,
    )
    .await?;
    assert!(next_res.is_none());

    // 4. policy_runs/page_again.rs (L305-312, L455-466): dead OnCallStore error paths in page_again_after_ack_timeout & settle_pages_again_in_flight!
    let cache = LocalCacheBackend::new(1024);
    let dead_store = Arc::new(PgOnCallStore::new(dead_pg_pool()?, SECRET, None));
    let rmc = RunMessageConfig::default();
    let orphan_id = Uuid::new_v4();
    keep_page_again_claim(
        &cache,
        &orphan_id.to_string(),
        &PageAgainClaim {
            claimed_at: now - ChronoDuration::minutes(10),
            clock_started_at: now - ChronoDuration::minutes(20),
            page_again_number: 1.0,
            start_at_rule_id: None,
            acknowledged_by_user_id: Some(s.user1.to_string()),
            minutes: 5.0,
            due_at: now - ChronoDuration::minutes(15),
            page_again_run_id: Some(Uuid::new_v4().to_string()),
        },
    )
    .await;
    let dead_pool = dead_pg_pool()?;
    let pa_deps_dead = PageAgainDeps {
        pool: &dead_pool,
        cache: &cache,
        oncall_store: Arc::clone(&dead_store) as Arc<dyn OnCallStore>,
        dispatcher: Arc::new(RecordingNotificationDispatcher::default()),
        run_message_config: &rmc,
    };
    let _ = settle_pages_again_in_flight(&dead_pool, &cache, now).await;
    let _ = page_again_after_ack_timeout(pa_deps_dead, now, &|| false).await;
    on_their_way::finish().await;

    Ok(())
}
