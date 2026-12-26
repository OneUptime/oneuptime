//! Wave 10B live PostgreSQL integration tests for `#16204`:
//! - `hooks/postmortem_hooks.rs` + `hooks/feeds.rs` + `hooks/paging.rs` + `hooks/lifecycle/mod.rs`
//!   + `hooks/episode_roles.rs`: `IncidentPostmortemActionItem` create/update hitting
//!     the names of a person and a monitor; API-key incident feed entry; episode template
//!     rendering + severity raise + member deletion; `UserOnCallLogTimeline` status=`Sent` inside
//!     `run_in_page_start` + `run_as_scheduled_send` across Alert/IncidentEpisode/AlertEpisode/CustomChannel;
//!     `AlertStateTimeline`/`IncidentEpisodeStateTimeline`/`AlertEpisodeStateTimeline` with
//!     `stateChangeNote`; and `IncidentEpisodeRoleMember` user handoff where target already holds role.
//! - `policy_runs/user_on_call_pending.rs` + `policy_runs/shift_reminders.rs` +
//!   `policy_runs/execute_pending.rs` + `record_on_call.rs`: observer page acknowledged while
//!   incident open, soft-deleted incident completion, Alert/IncidentEpisode/AlertEpisode/TestPage
//!   logs, raw SQL fallback when `UserOnCallLog` update hook rejects, shift reminder
//!   `Claim::InFlight` / `Claim::Reclaimed` / `Claim::AlreadySent` + `delete_ledger_row` /
//!   `release_claim` on send failure, `AiHoldOutcomeUpdate::Clear` on deleted/archived policy, and
//!   `schedule_on_call_policies_for_record_at` with AI hold & archived policy.
//! - `monitor_pause/edits.rs` + `monitor_pause.rs` + `hooks/records/helpers.rs` +
//!   `hooks/records/episodes.rs` + `hooks/user_overrides.rs`: open incident monitor/status edit
//!   (`record_holds_monitors`), ongoing scheduled maintenance status/monitor edit
//!   (`apply_event_edit`), resolving incident while maintenance holds monitor, non-root caller
//!   lacking `CreateAlertStateTimeline` when acknowledging linked alerts, `ObjectID`-wrapped
//!   `incidentIdsToAdd` + single-episode conflict pluralization + unreachable private incident
//!   refusal, non-root user override create/delete + overlapping precedence sort + next-in-rotation
//!   cover update.
//! - `who_is_told/levels.rs` + `who_is_told/people.rs` + `rules/{sla_reminders,mod,label_privacy,owner_runbook,alert_incident}.rs`
//!   + `custom_channel_actions.rs`: `LevelReader` with `pageNextInRotation` (2-user & 1-user),
//!     `read_fallback_channels` (broken Slack workspace token, unverified admin SMS, WhatsApp,
//!     Webhook), `refresh_reminder_schedule` (`"ongoing"`/`"ended"` stop states & future `startsAt`
//!     with `remindWhileScheduled = false`), monitor label/owner inheritance, `AlertEpisode` rule
//!     subject, order-based alert-to-incident severity fallback, and `custom_channel_actions::act`
//!     `Escalate` (`NotEscalated`) + `Resolve` without resolved state.

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_base_api::InMemoryAuthResolver;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnUpdate, PgHookRegistry,
    PgService, PgServiceConfig, SqlxPgExecutor, UpdateBy, UserPermission,
    UserTenantAccessPermission,
};
use ou_delivery_ledger::timing::{
    remember_due_time_of, remember_page_start_of, run_as_scheduled_send, run_in_page_start,
    PageStartMoment, ScheduledSendMoment,
};
use ou_domain_incidents::custom_channel_actions::{
    act as act_custom_channel, CustomChannelActionResult, CUSTOM_CHANNEL_ACTION_TOKEN_PURPOSE,
};
use ou_domain_incidents::escalation::TriggeredRecordKind;
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::live_notifications::LiveNotificationDispatcher;
use ou_domain_incidents::monitor_pause::release_monitors_on_incident_resolve;
use ou_domain_incidents::on_their_way;
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::policy_runs::execute_pending::{execute_pending_runs, ExecutePendingDeps};
use ou_domain_incidents::policy_runs::run_message::RunMessageConfig;
use ou_domain_incidents::policy_runs::shift_reminders::{
    run_shift_reminder_sweep, ShiftReminderDeps,
};
use ou_domain_incidents::policy_runs::user_on_call_pending::{
    execute_pending_user_on_call_logs, UserOnCallPendingDeps,
};
use ou_domain_incidents::record_on_call::schedule_on_call_policies_for_record_at;
use ou_domain_incidents::rules::{
    apply_label_rules, apply_owner_rules, evaluate_alert_incident_rules, refresh_reminder_schedule,
    AlertIncidentRuleResult, ReminderRecordKind, RuleRecordKind,
};
use ou_domain_incidents::state::{
    IncidentsDomainState, IncidentsSharedParts, ManualClock, OnCallStore,
    RecordingNotificationDispatcher, ReferenceAiDraftProvider, ReferenceTranscriptProvider,
};
use ou_domain_incidents::twilio::InMemoryTwilioAccounts;
use ou_domain_incidents::who_is_told::levels::LevelReader;
use ou_domain_incidents::who_is_told::model::Channel;
use ou_domain_incidents::who_is_told::people::read_fallback_channels;
use ou_domain_incidents::who_is_told::targets::NotPaged;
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
use ou_runtime::app_metrics::notification::{PageStartKind, SendSchedule};
use ou_workers::user_notifications::{ChannelDispatcher, UserNotificationService};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "wave10-test-secret-0123456789abcdef";

#[derive(Debug, Clone)]
struct FailingMailTransport;

#[async_trait]
impl MailTransport for FailingMailTransport {
    fn provider_name(&self) -> &'static str {
        "Wave10FailingSendGrid"
    }

    async fn send_mail(&self, _message: &EmailMessage) -> Result<Option<String>, EmailError> {
        Err(EmailError::Provider {
            provider: "Wave10FailingSendGrid".to_string(),
            status_code: Some(503),
            message: "simulated SMTP failure".to_string(),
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
struct CountingMailTransport {
    sent: Arc<AtomicUsize>,
}

#[async_trait]
impl MailTransport for CountingMailTransport {
    fn provider_name(&self) -> &'static str {
        "Wave10CountingSendGrid"
    }

    async fn send_mail(&self, _message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.sent.fetch_add(1, Ordering::SeqCst);
        Ok(Some("msg-ok".to_string()))
    }
}

#[derive(Debug, Clone)]
struct CountingMailTransports {
    sent: Arc<AtomicUsize>,
}

#[async_trait]
impl MailTransports for CountingMailTransports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(CountingMailTransport {
            sent: Arc::clone(&self.sent),
        }))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(CountingMailTransport {
            sent: Arc::clone(&self.sent),
        })
    }
}

struct RejectUserOnCallLogUpdateHook;

#[async_trait]
impl ModelHooks for RejectUserOnCallLogUpdateHook {
    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        _update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        Err(DbError::BadData(
            "forced hook rejection to test raw SQL fallback".to_string(),
        ))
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
            sendgrid_api_key: Some("SG.wave10".to_string()),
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

fn build_hooked_service_with_cache(
    pool: &PgPool,
    cache: Option<Arc<dyn CacheBackend>>,
) -> TestResult<Arc<PgService>> {
    let mut registry = PgHookRegistry::new();
    register_base_model_hooks(&mut registry, &ModelHookDeps::default())?;
    let mut deps = IncidentsHookDeps::default().with_postgres(pool.clone());
    if let Some(c) = cache {
        deps = deps.with_cache(c);
    }
    assert!(format!("{deps:?}").contains("IncidentsHookDeps"));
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

fn build_hooked_service(pool: &PgPool) -> TestResult<Arc<PgService>> {
    build_hooked_service_with_cache(pool, None)
}

fn build_domain_state(
    pool: &PgPool,
    service: Arc<PgService>,
    now: chrono::DateTime<Utc>,
) -> Arc<IncidentsDomainState> {
    let state = IncidentsDomainState::new(
        Arc::new(InMemoryAuthResolver::new(SECRET)),
        Arc::new(PgIncidentsStore::new(pool.clone())),
        Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None)),
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(RecordingNotificationDispatcher::default()),
        SECRET,
        Arc::new(ManualClock::new(now)),
        IncidentsSharedParts::in_process(),
    );
    state.set_record_service(service);
    state
}

fn uid_short(id: Uuid) -> String {
    id.to_string()[..8].to_string()
}

async fn insert_exec_timeline(
    pool: &PgPool,
    project_id: Uuid,
    policy_id: Uuid,
    esc_rule_id: Uuid,
    exec_id: Uuid,
    user_id: Uuid,
) -> Result<Uuid, sqlx::Error> {
    let tl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline"
           ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
            "onCallDutyPolicyExecutionLogId", "alertSentToUserId", "status", "statusMessage",
            "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, 'Executing', 'step', 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(tl_id)
    .bind(project_id)
    .bind(policy_id)
    .bind(esc_rule_id)
    .bind(exec_id)
    .bind(user_id)
    .execute(pool)
    .await?;
    Ok(tl_id)
}

struct Seed {
    project_id: Uuid,
    user1: Uuid,
    user2: Uuid,
    user_no_name: Uuid,
    user_blank: Uuid,
    team1: Uuid,
    label1: Uuid,
    mon_label: Uuid,
    inc_created: Uuid,
    inc_resolved: Uuid,
    inc_sev_crit: Uuid,
    inc_sev_minor: Uuid,
    alert_created: Uuid,
    alert_acked: Uuid,
    alert_resolved: Uuid,
    alert_sev_crit: Uuid,
    alert_sev_minor: Uuid,
    mon_op: Uuid,
    mon_down: Uuid,
    monitor1: Uuid,
    monitor2: Uuid,
    sm_sched: Uuid,
    sm_ongoing: Uuid,
}

async fn seed(pool: &PgPool) -> TestResult<Seed> {
    let project_id = Uuid::new_v4();
    let user1 = Uuid::new_v4();
    let user2 = Uuid::new_v4();
    let user_no_name = Uuid::new_v4();
    let user_blank = Uuid::new_v4();
    let team1 = Uuid::new_v4();
    let team2 = Uuid::new_v4();
    let label1 = Uuid::new_v4();
    let mon_label = Uuid::new_v4();
    let inc_created = Uuid::new_v4();
    let inc_acked = Uuid::new_v4();
    let inc_resolved = Uuid::new_v4();
    let inc_sev_crit = Uuid::new_v4();
    let inc_sev_minor = Uuid::new_v4();
    let alert_created = Uuid::new_v4();
    let alert_acked = Uuid::new_v4();
    let alert_resolved = Uuid::new_v4();
    let alert_sev_crit = Uuid::new_v4();
    let alert_sev_minor = Uuid::new_v4();
    let mon_op = Uuid::new_v4();
    let mon_down = Uuid::new_v4();
    let monitor1 = Uuid::new_v4();
    let monitor2 = Uuid::new_v4();
    let sm_sched = Uuid::new_v4();
    let sm_ongoing = Uuid::new_v4();
    let sm_ended = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Wave10 Project', $2, 'System', NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("w10-{}", uid_short(project_id)))
    .execute(pool)
    .await?;

    for (uid, name, email) in [
        (
            user1,
            Some("Alice OnCall"),
            format!("alice-{}@example.test", uid_short(user1)),
        ),
        (
            user2,
            Some("Bob Responder"),
            format!("bob-{}@example.test", uid_short(user2)),
        ),
        (
            user_no_name,
            None,
            format!("noname-{}@example.test", uid_short(user_no_name)),
        ),
        (user_blank, Some("   "), String::new()),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isEmailVerified", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, TRUE, NOW(), NOW())"#,
        )
        .bind(uid)
        .bind(name)
        .bind(&email)
        .bind(format!("usr-{}", uid_short(uid)))
        .execute(pool)
        .await?;
    }

    for (tid, name) in [(team1, "Team Alpha"), (team2, "Team Beta")] {
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 'System', NOW(), NOW())"#,
        )
        .bind(tid)
        .bind(project_id)
        .bind(name)
        .bind(format!("team-{}", uid_short(tid)))
        .execute(pool)
        .await?;
    }

    for (tid, uid) in [
        (team1, user1),
        (team1, user2),
        (team1, user_no_name),
        (team1, user_blank),
        (team2, user2),
    ] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, TRUE, 'System', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(tid)
        .bind(uid)
        .execute(pool)
        .await?;
    }

    for (lid, name) in [(label1, "prod"), (mon_label, "tier-0")] {
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, '#3b82f6', 'System', NOW(), NOW())"#,
        )
        .bind(lid)
        .bind(project_id)
        .bind(name)
        .bind(format!("lbl-{}", uid_short(lid)))
        .execute(pool)
        .await?;
    }

    for (id, name, ord, is_c, is_a, is_r) in [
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
        .bind(format!("is-{}", uid_short(id)))
        .bind(ord)
        .bind(is_c)
        .bind(is_a)
        .bind(is_r)
        .execute(pool)
        .await?;
    }

    for (id, name, ord) in [
        (inc_sev_crit, "Critical", 1i32),
        (inc_sev_minor, "Minor", 2i32),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, '#ef4444', $5, 'System', NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("isev-{}", uid_short(id)))
        .bind(ord)
        .execute(pool)
        .await?;
    }

    for (id, name, ord, is_c, is_a, is_r) in [
        (alert_created, "Triggered", 1i32, true, false, false),
        (alert_acked, "Acknowledged", 2i32, false, true, false),
        (alert_resolved, "Resolved", 3i32, false, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, '#f59e0b', $4, $5, $6, $7, 'System', NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(ord)
        .bind(is_c)
        .bind(is_a)
        .bind(is_r)
        .execute(pool)
        .await?;
    }

    for (id, name, ord) in [
        (alert_sev_crit, "Sev1", 1i32),
        (alert_sev_minor, "Sev2", 2i32),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, '#f59e0b', $5, 'System', NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("asev-{}", uid_short(id)))
        .bind(ord)
        .execute(pool)
        .await?;
    }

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
        .bind(format!("ms-{}", uid_short(id)))
        .bind(prio)
        .bind(is_op)
        .bind(!is_op)
        .execute(pool)
        .await?;
    }

    for (mid, name) in [(monitor1, "API Gateway"), (monitor2, "Auth Service")] {
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 'Website', $5, 'System', NOW(), NOW())"#,
        )
        .bind(mid)
        .bind(project_id)
        .bind(name)
        .bind(format!("mon-{}", uid_short(mid)))
        .bind(mon_op)
        .execute(pool)
        .await?;
    }

    for (id, name, ord, is_s, is_o, is_e, is_r) in [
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
        .bind(format!("sms-{}", uid_short(id)))
        .bind(ord)
        .bind(is_s)
        .bind(is_o)
        .bind(is_e)
        .bind(is_r)
        .execute(pool)
        .await?;
    }

    Ok(Seed {
        project_id,
        user1,
        user2,
        user_no_name,
        user_blank,
        team1,
        label1,
        mon_label,
        inc_created,
        inc_resolved,
        inc_sev_crit,
        inc_sev_minor,
        alert_created,
        alert_acked,
        alert_resolved,
        alert_sev_crit,
        alert_sev_minor,
        mon_op,
        mon_down,
        monitor1,
        monitor2,
        sm_sched,
        sm_ongoing,
    })
}

fn non_root_props(project_id: Uuid, user_id: Uuid, perms: &[&str]) -> InteractionProps {
    let mut props = InteractionProps {
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        ..InteractionProps::default()
    };
    let perm_list: Vec<UserPermission> = perms.iter().map(|p| UserPermission::allow(*p)).collect();
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: perm_list,
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

// ============================================================================
// Test 1: hooks/postmortem_hooks, hooks/feeds, hooks/paging, hooks/lifecycle, hooks/episode_roles
// ============================================================================
#[tokio::test]
async fn wave10_hooks_feeds_postmortem_paging_lifecycle_and_episode_roles_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(10_000));
    let svc = build_hooked_service_with_cache(&pool, Some(Arc::clone(&cache)))?;
    let root = InteractionProps::root();

    // 1. Create Incident with apiKeyId and user_id = None -> FeedApiKeyActor in hooks/feeds.rs
    let inc_tbl = find_table("Incident").ok_or("Incident table missing")?;
    let mut api_props = InteractionProps::root();
    api_props.api_key_id = Some(Uuid::new_v4().to_string());
    api_props.user_id = None;
    let inc_row = svc
        .create(
            inc_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "title": "API-Key Incident",
                "currentIncidentStateId": s.inc_created,
                "incidentSeverityId": s.inc_sev_crit,
            }))?,
            &api_props,
            Vec::new(),
        )
        .await?;
    let inc1_id = Uuid::parse_str(
        inc_row
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("inc1 id")?,
    )?;

    // Second incident with minor severity for episode member removal test.
    let inc2_row = svc
        .create(
            inc_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "title": "Second Incident",
                "currentIncidentStateId": s.inc_created,
                "incidentSeverityId": s.inc_sev_minor,
            }))?,
            &root,
            Vec::new(),
        )
        .await?;
    let inc2_id = Uuid::parse_str(
        inc2_row
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("inc2 id")?,
    )?;

    // 2. PostmortemActionItemHooks: create with named user, email-only user, blank user, then update status/owner/monitor!
    let ai_tbl = find_table("IncidentPostmortemActionItem").ok_or("action item table missing")?;
    for (title, owner, status) in [
        ("Add circuit breaker", Some(s.user1), "Open"),
        ("Write runbook", Some(s.user_no_name), "Done"),
        ("Audit alerts", Some(s.user_blank), "WontDo"),
    ] {
        let mut d: Map<String, Value> = serde_json::from_value(json!({
            "projectId": s.project_id,
            "incidentId": inc1_id,
            "title": title,
            "status": status,
            "monitorId": s.monitor1,
        }))?;
        if let Some(o) = owner {
            d.insert("ownerUserId".to_string(), json!(o));
        }
        let created = svc.create(ai_tbl, d, &root, Vec::new()).await?;
        let item_id = Uuid::parse_str(
            created
                .record
                .get("_id")
                .and_then(Value::as_str)
                .ok_or("item id")?,
        )?;

        if title == "Add circuit breaker" {
            svc.update_one_by_id(
                ai_tbl,
                item_id,
                serde_json::from_value(json!({
                    "status": "Done",
                    "ownerUserId": s.user2,
                    "monitorId": s.monitor2,
                }))?,
                None,
                &root,
            )
            .await?;

            svc.update_one_by_id(
                ai_tbl,
                item_id,
                serde_json::from_value(json!({
                    "status": "Open",
                    "ownerUserId": Value::Null,
                    "monitorId": Value::Null,
                }))?,
                None,
                &root,
            )
            .await?;
        }
    }

    // 3. Episode templates + severity raise + member deletion (hooks/feeds.rs L833-880 & L1136-1145)
    let ep_tbl = find_table("IncidentEpisode").ok_or("IncidentEpisode missing")?;
    let ep_row = svc
        .create(
            ep_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "title": "Initial Episode",
                "titleTemplate": "Outage ({{incidentCount}} incidents)",
                "descriptionTemplate": "Currently tracking {{incidentCount}} incidents",
                "currentIncidentStateId": s.inc_created,
                "incidentSeverityId": s.inc_sev_minor,
            }))?,
            &root,
            Vec::new(),
        )
        .await?;
    let ep_id = Uuid::parse_str(
        ep_row
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("ep id")?,
    )?;

    let mem_tbl = find_table("IncidentEpisodeMember").ok_or("IncidentEpisodeMember missing")?;
    let m1 = svc
        .create(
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
    assert!(m1.record.get("_id").is_some());

    let m2 = svc
        .create(
            mem_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "incidentEpisodeId": ep_id,
                "incidentId": inc2_id,
            }))?,
            &root,
            Vec::new(),
        )
        .await?;
    let m2_id = Uuid::parse_str(
        m2.record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("m2 id")?,
    )?;
    svc.delete_one_by_id(mem_tbl, m2_id, false, &root).await?;

    let (ep_title, ep_sev): (Option<String>, Option<Uuid>) = sqlx::query_as(
        r#"SELECT "title", "incidentSeverityId" FROM "IncidentEpisode" WHERE "_id" = $1"#,
    )
    .bind(ep_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(ep_sev, Some(s.inc_sev_crit));
    assert!(ep_title
        .as_deref()
        .unwrap_or_default()
        .contains("Outage (1 incidents)"));

    // 4. hooks/episode_roles.rs: update IncidentEpisodeRoleMember userId where target ALREADY has IncidentMember
    let role_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentRole" ("_id", "version", "projectId", "name", "slug", "color", "canAssignMultipleUsers", "isPrimaryRole", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Commander', $3, '#ef4444', TRUE, FALSE, 'System', NOW(), NOW())"#,
    )
    .bind(role_id)
    .bind(s.project_id)
    .bind(format!("role-{}", uid_short(role_id)))
    .execute(&pool)
    .await?;

    for uid in [s.user1, s.user2] {
        sqlx::query(
            r#"INSERT INTO "IncidentMember" ("_id", "version", "projectId", "incidentId", "userId", "incidentRoleId", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, 'System', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(s.project_id)
        .bind(inc1_id)
        .bind(uid)
        .bind(role_id)
        .execute(&pool)
        .await?;
    }

    let ep_role_tbl =
        find_table("IncidentEpisodeRoleMember").ok_or("IncidentEpisodeRoleMember missing")?;
    let ep_role = svc
        .create(
            ep_role_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "incidentEpisodeId": ep_id,
                "userId": s.user1,
                "incidentRoleId": role_id,
            }))?,
            &root,
            Vec::new(),
        )
        .await?;
    let ep_role_id = Uuid::parse_str(
        ep_role
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("ep_role id")?,
    )?;
    svc.update_one_by_id(
        ep_role_tbl,
        ep_role_id,
        serde_json::from_value(json!({ "userId": s.user2 }))?,
        None,
        &root,
    )
    .await?;

    // 5. hooks/lifecycle/mod.rs + hooks/records/episodes.rs: Alert, IncidentEpisode, AlertEpisode state timelines with stateChangeNote
    let alert_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Test Alert', $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(alert_id)
    .bind(s.project_id)
    .bind(s.alert_created)
    .bind(s.alert_sev_crit)
    .execute(&pool)
    .await?;

    let aep_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertEpisode" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Test Alert Episode', $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(aep_id)
    .bind(s.project_id)
    .bind(s.alert_created)
    .bind(s.alert_sev_crit)
    .execute(&pool)
    .await?;

    let ast_tbl = find_table("AlertStateTimeline").ok_or("AlertStateTimeline missing")?;
    svc.create(
        ast_tbl,
        serde_json::from_value(json!({
            "projectId": s.project_id,
            "alertId": alert_id,
            "alertStateId": s.alert_acked,
            "stateChangeNote": "Acking alert from wave10",
        }))?,
        &root,
        Vec::new(),
    )
    .await?;

    let iest_tbl =
        find_table("IncidentEpisodeStateTimeline").ok_or("IncidentEpisodeStateTimeline missing")?;
    svc.create(
        iest_tbl,
        serde_json::from_value(json!({
            "projectId": s.project_id,
            "incidentEpisodeId": ep_id,
            "incidentStateId": s.inc_resolved,
            "startsAt": Utc::now().to_rfc3339(),
            "stateChangeNote": "Resolved incident episode with note",
        }))?,
        &root,
        Vec::new(),
    )
    .await?;

    let aest_tbl =
        find_table("AlertEpisodeStateTimeline").ok_or("AlertEpisodeStateTimeline missing")?;
    svc.create(
        aest_tbl,
        serde_json::from_value(json!({
            "projectId": s.project_id,
            "alertEpisodeId": aep_id,
            "alertStateId": s.alert_resolved,
            "stateChangeNote": "Resolved alert episode with note",
        }))?,
        &root,
        Vec::new(),
    )
    .await?;

    // 6. hooks/paging.rs: UserOnCallLogTimeline status='Sent' inside run_in_page_start + run_as_scheduled_send
    let policy_id = Uuid::new_v4();
    let esc_rule_id = Uuid::new_v4();
    let custom_ch_id = Uuid::new_v4();
    let email_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Wave10 Policy', $3, 'System', NOW(), NOW())"#,
    )
    .bind(policy_id)
    .bind(s.project_id)
    .bind(format!("pol-{}", uid_short(policy_id)))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId", "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'Level 1', 1, 5, 'System', NOW(), NOW())"#,
    )
    .bind(esc_rule_id)
    .bind(s.project_id)
    .bind(policy_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email", "verificationCode", "isVerified", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'alice@example.test', '123456', TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(email_id)
    .bind(s.project_id)
    .bind(s.user1)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "CustomNotificationChannel" ("_id", "version", "name", "transport", "secret", "mqttRetain", "isEnabled", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, 'PagerBridge', 'Webhook', 'sec', FALSE, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(custom_ch_id)
    .execute(&pool)
    .await?;

    let uocl_tl_tbl = find_table("UserOnCallLogTimeline").ok_or("UserOnCallLogTimeline missing")?;
    let page_moment = PageStartMoment {
        started_at: Utc::now() - ChronoDuration::seconds(3),
        start: PageStartKind::RecordCreated,
    };
    let sched_moment = ScheduledSendMoment {
        due_at: Utc::now() - ChronoDuration::seconds(2),
        schedule: SendSchedule::RuleWait,
    };

    for (idx, (col_opt, val_opt, use_custom)) in [
        (Some("triggeredByAlertId"), Some(alert_id), false),
        (Some("triggeredByIncidentEpisodeId"), Some(ep_id), false),
        (Some("triggeredByAlertEpisodeId"), Some(aep_id), false),
        (None, None, true),
    ]
    .into_iter()
    .enumerate()
    {
        let exec_id = Uuid::new_v4();
        let uocl_id = Uuid::new_v4();
        let tl_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'Executing', 'running', 'Incident Created', 'System', NOW(), NOW())"#,
        )
        .bind(exec_id)
        .bind(s.project_id)
        .bind(policy_id)
        .execute(&pool)
        .await?;

        let exec_tl_id = insert_exec_timeline(
            &pool,
            s.project_id,
            policy_id,
            esc_rule_id,
            exec_id,
            s.user1,
        )
        .await?;

        sqlx::query(
            r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, $7, $6, 'Executing', 'paging', 'Incident Created', 'System', NOW(), NOW())"#,
        )
        .bind(uocl_id)
        .bind(s.project_id)
        .bind(policy_id)
        .bind(esc_rule_id)
        .bind(exec_id)
        .bind(s.user1)
        .bind(exec_tl_id)
        .execute(&pool)
        .await?;

        let (email_col, custom_col) = if use_custom {
            (None, Some(custom_ch_id))
        } else {
            (Some(email_id), None)
        };
        let extra_col = col_opt.unwrap_or("triggeredByIncidentId");
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "UserOnCallLogTimeline" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userNotificationLogId", "userId", "userEmailId", "customNotificationChannelId", "{extra_col}", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, $11, $6, $7, $8, $9, $10, 'Scheduled', 'queued', 'Incident Created', 'System', NOW(), NOW())"#
        )))
        .bind(tl_id)
        .bind(s.project_id)
        .bind(policy_id)
        .bind(esc_rule_id)
        .bind(exec_id)
        .bind(uocl_id)
        .bind(s.user1)
        .bind(email_col)
        .bind(custom_col)
        .bind(val_opt)
        .bind(exec_tl_id)
        .execute(&pool)
        .await?;

        // Remember timing in cache so NotificationHooks::record_sent_notifications_timing picks it up!
        if idx % 2 == 0 {
            run_in_page_start(
                page_moment,
                remember_page_start_of(cache.as_ref(), &tl_id.to_string()),
            )
            .await;
        } else {
            run_as_scheduled_send(
                sched_moment,
                remember_due_time_of(cache.as_ref(), &tl_id.to_string()),
            )
            .await;
        }

        let upd: Map<String, Value> = serde_json::from_value(json!({
            "status": "Sent",
            "statusMessage": "Delivered",
        }))?;
        run_in_page_start(
            page_moment,
            run_as_scheduled_send(
                sched_moment,
                svc.update_one_by_id(uocl_tl_tbl, tl_id, upd, None, &root),
            ),
        )
        .await?;
    }

    Ok(())
}

// ============================================================================
// Test 2: policy_runs/user_on_call_pending, shift_reminders, execute_pending, record_on_call
// ============================================================================
#[tokio::test]
async fn wave10_policy_runs_shift_reminders_and_record_on_call_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let now = Utc::now();
    let cache = LocalCacheBackend::new(10_000);

    let policy_id = Uuid::new_v4();
    let deleted_policy_id = Uuid::new_v4();
    let archived_policy_id = Uuid::new_v4();
    let esc_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Active Policy', $3, 'System', NOW(), NOW())"#,
    )
    .bind(policy_id)
    .bind(s.project_id)
    .bind(format!("p-{}", uid_short(policy_id)))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "deletedAt", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Deleted Policy', $3, NOW(), 'System', NOW(), NOW())"#,
    )
    .bind(deleted_policy_id)
    .bind(s.project_id)
    .bind(format!("pd-{}", uid_short(deleted_policy_id)))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "isArchived", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Archived Policy', $3, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(archived_policy_id)
    .bind(s.project_id)
    .bind(format!("pa-{}", uid_short(archived_policy_id)))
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

    let email_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email", "verificationCode", "isVerified", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'alice@example.test', '123456', TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(email_id)
    .bind(s.project_id)
    .bind(s.user1)
    .execute(&pool)
    .await?;

    // 1. user_on_call_pending: observer page acknowledged while incident still Open (L829-837)
    //    + soft-deleted incident (L801-806)
    //    + Alert / IncidentEpisode / AlertEpisode / TestPage (Alert & Incident) logs (L195-210)
    //    + RejectUserOnCallLogUpdateHook raw SQL fallback (L231-247)
    let open_inc = Uuid::new_v4();
    let deleted_inc = Uuid::new_v4();
    let open_alert = Uuid::new_v4();
    let open_iep = Uuid::new_v4();
    let open_aep = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Open Observer Inc', $5, $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(open_inc)
    .bind(s.project_id)
    .bind(s.inc_created)
    .bind(s.inc_sev_crit)
    .bind(format!("inc-{}", uid_short(open_inc)))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "deletedAt", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Deleted Inc', $5, $3, $4, NOW(), 'System', NOW(), NOW())"#,
    )
    .bind(deleted_inc)
    .bind(s.project_id)
    .bind(s.inc_created)
    .bind(s.inc_sev_crit)
    .bind(format!("inc-{}", uid_short(deleted_inc)))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Open Alert', $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(open_alert)
    .bind(s.project_id)
    .bind(s.alert_created)
    .bind(s.alert_sev_crit)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentEpisode" ("_id", "version", "projectId", "title", "currentIncidentStateId", "incidentSeverityId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Open IEp', $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(open_iep)
    .bind(s.project_id)
    .bind(s.inc_created)
    .bind(s.inc_sev_crit)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AlertEpisode" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Open AEp', $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(open_aep)
    .bind(s.project_id)
    .bind(s.alert_created)
    .bind(s.alert_sev_crit)
    .execute(&pool)
    .await?;

    let seed_pending = |exec_id: Uuid,
                        uocl_id: Uuid,
                        is_observer: bool,
                        acked: bool,
                        test_kind: Option<&'static str>,
                        col: Option<&'static str>,
                        rec_id: Option<Uuid>| {
        let pool = pool.clone();
        let project_id = s.project_id;
        let user1 = s.user1;
        async move {
            sqlx::query(
                r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
                   ("_id", "version", "projectId", "onCallDutyPolicyId", "status", "statusMessage",
                    "userNotificationEventType", "isObserverPage", "acknowledgedAt", "testPageRecordKind",
                    "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, 'Executing', 'running', 'Incident Created', $4, $5, $6, 'System', NOW(), NOW())"#,
            )
            .bind(exec_id)
            .bind(project_id)
            .bind(policy_id)
            .bind(is_observer)
            .bind(acked.then_some(now))
            .bind(test_kind)
            .execute(&pool)
            .await?;

            let exec_tl_id =
                insert_exec_timeline(&pool, project_id, policy_id, esc_rule_id, exec_id, user1)
                    .await?;

            if let (Some(c), Some(rid)) = (col, rec_id) {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "UserOnCallLog"
                       ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                        "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userId", "{c}", "status", "statusMessage",
                        "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, 1, $2, $3, $4, $5, $8, $6, $7, 'Executing', 'pending', 'Incident Created', 'System', NOW(), NOW())"#
                )))
                .bind(uocl_id)
                .bind(project_id)
                .bind(policy_id)
                .bind(esc_rule_id)
                .bind(exec_id)
                .bind(user1)
                .bind(rid)
                .bind(exec_tl_id)
                .execute(&pool)
                .await?;
            } else {
                sqlx::query(
                    r#"INSERT INTO "UserOnCallLog"
                       ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                        "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userId", "status", "statusMessage",
                        "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, 1, $2, $3, $4, $5, $7, $6, 'Executing', 'pending', 'Incident Created', 'System', NOW(), NOW())"#,
                )
                .bind(uocl_id)
                .bind(project_id)
                .bind(policy_id)
                .bind(esc_rule_id)
                .bind(exec_id)
                .bind(user1)
                .bind(exec_tl_id)
                .execute(&pool)
                .await?;
            }
            Ok::<(), sqlx::Error>(())
        }
    };

    let obs_uocl = Uuid::new_v4();
    seed_pending(
        Uuid::new_v4(),
        obs_uocl,
        true,
        true,
        None,
        Some("triggeredByIncidentId"),
        Some(open_inc),
    )
    .await?;
    let del_uocl = Uuid::new_v4();
    seed_pending(
        Uuid::new_v4(),
        del_uocl,
        false,
        false,
        None,
        Some("triggeredByIncidentId"),
        Some(deleted_inc),
    )
    .await?;
    let alert_uocl = Uuid::new_v4();
    seed_pending(
        Uuid::new_v4(),
        alert_uocl,
        false,
        false,
        None,
        Some("triggeredByAlertId"),
        Some(open_alert),
    )
    .await?;
    let iep_uocl = Uuid::new_v4();
    seed_pending(
        Uuid::new_v4(),
        iep_uocl,
        false,
        false,
        None,
        Some("triggeredByIncidentEpisodeId"),
        Some(open_iep),
    )
    .await?;
    let aep_uocl = Uuid::new_v4();
    seed_pending(
        Uuid::new_v4(),
        aep_uocl,
        false,
        false,
        None,
        Some("triggeredByAlertEpisodeId"),
        Some(open_aep),
    )
    .await?;
    let test_alert_uocl = Uuid::new_v4();
    seed_pending(
        Uuid::new_v4(),
        test_alert_uocl,
        false,
        false,
        Some("Alert"),
        None,
        None,
    )
    .await?;
    let test_inc_uocl = Uuid::new_v4();
    seed_pending(
        Uuid::new_v4(),
        test_inc_uocl,
        false,
        false,
        Some("Incident"),
        None,
        None,
    )
    .await?;

    let mut reject_reg = PgHookRegistry::new();
    reject_reg.register("UserOnCallLog", Arc::new(RejectUserOnCallLogUpdateHook))?;
    let reject_svc = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: reject_reg,
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let live_disp = LiveNotificationDispatcher::new(
        pool.clone(),
        None,
        Arc::new(InMemoryTwilioAccounts::default()),
        SECRET,
        None,
    );
    let pending_deps = UserOnCallPendingDeps {
        pool: &pool,
        service: &reject_svc,
        cache: &cache,
        dispatcher: &live_disp,
    };
    let pending_rep = execute_pending_user_on_call_logs(pending_deps, now, &|| false).await?;
    on_their_way::finish().await;
    assert!(pending_rep.completed >= 2, "pending_rep={pending_rep:?}");

    let obs_msg: Option<String> =
        sqlx::query_scalar(r#"SELECT "statusMessage" FROM "UserOnCallLog" WHERE "_id" = $1"#)
            .bind(obs_uocl)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        obs_msg.as_deref(),
        Some("Execution completed because this page is acknowledged.")
    );
    let del_msg: Option<String> =
        sqlx::query_scalar(r#"SELECT "statusMessage" FROM "UserOnCallLog" WHERE "_id" = $1"#)
            .bind(del_uocl)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        del_msg.as_deref(),
        Some("Execution completed because incident is deleted.")
    );

    // 2. policy_runs/execute_pending.rs: Waiting runs with aiHoldOutcome='Holding' + deleted/archived policy -> AiHoldOutcomeUpdate::Clear
    let del_run = Uuid::new_v4();
    let arch_run = Uuid::new_v4();
    for (run_id, pid) in [(del_run, deleted_policy_id), (arch_run, archived_policy_id)] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
               ("_id", "version", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId",
                "status", "statusMessage", "userNotificationEventType", "pagingStartsAt", "aiHoldOutcome",
                "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 'Waiting', 'ai hold', 'Incident Created', $5, 'Holding', 'System', NOW(), NOW())"#,
        )
        .bind(run_id)
        .bind(s.project_id)
        .bind(pid)
        .bind(open_inc)
        .bind(now - ChronoDuration::minutes(2))
        .execute(&pool)
        .await?;
    }

    let oncall_store = Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None));
    let rmc = RunMessageConfig::default();
    let exec_deps = ExecutePendingDeps {
        pool: &pool,
        cache: &cache,
        oncall_store: Arc::clone(&oncall_store) as Arc<dyn OnCallStore>,
        dispatcher: Arc::new(RecordingNotificationDispatcher::default()),
        run_message_config: &rmc,
    };
    let exec_rep = execute_pending_runs(exec_deps, now, &|| false).await?;
    on_their_way::finish().await;
    assert!(
        exec_rep.ended >= 2 || exec_rep.failed >= 1,
        "exec_rep={exec_rep:?}"
    );
    let cleared_ai: Option<String> = sqlx::query_scalar(
        r#"SELECT "aiHoldOutcome" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
    )
    .bind(arch_run)
    .fetch_one(&pool)
    .await?;
    assert!(cleared_ai.is_none());

    // 3. policy_runs/shift_reminders.rs: shift_start = now + 55m, minutesBeforeShift = 60 -> due_at = now - 5m!
    //    Hits Claim::InFlight, Claim::Reclaimed + delete_ledger_row/release_claim on failing mail, then Claim::AlreadySent!
    let sched_id = Uuid::new_v4();
    let layer_id = Uuid::new_v4();
    let shift_sec = chrono::DateTime::<Utc>::from_timestamp(
        ((now + ChronoDuration::minutes(55)).timestamp() / 60) * 60,
        0,
    )
    .ok_or("shift timestamp")?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Primary Rotation', $3, 'System', NOW(), NOW())"#,
    )
    .bind(sched_id)
    .bind(s.project_id)
    .bind(format!("sch-{}", uid_short(sched_id)))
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
    .bind(shift_sec)
    .bind(json!({"_type": "Recurring", "value": {"intervalType": "Day", "intervalCount": {"_type": "PositiveNumber", "value": 1}}}))
    .bind(json!({"_type": "RestrictionTimes", "value": {"restictionType": "None", "dayRestrictionTimes": null, "weeklyRestrictionTimes": []}}))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayerUser"
           ("_id", "version", "projectId", "onCallDutyPolicyScheduleId", "onCallDutyPolicyScheduleLayerId", "userId", "order",
            "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, 1, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(sched_id)
    .bind(layer_id)
    .bind(s.user1)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "UserOnCallShiftReminder"
           ("_id", "version", "projectId", "userId", "minutesBeforeShift",
            "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 60, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(s.user1)
    .execute(&pool)
    .await?;

    let log_row_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserOnCallShiftReminderLog"
           ("_id", "version", "projectId", "userId", "onCallDutyPolicyScheduleId",
            "shiftStartsAt", "minutesBeforeShift", "kind", "claimedAt", "sentAt",
            "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, 60, 'reminder', $6, NULL, 'System', NOW(), NOW())"#,
    )
    .bind(log_row_id)
    .bind(s.project_id)
    .bind(s.user1)
    .bind(sched_id)
    .bind(shift_sec)
    .bind(now - ChronoDuration::minutes(1))
    .execute(&pool)
    .await?;

    let env = EnvSource::from_pairs([("HOST", "oneuptime.test")]);
    let failing_mail = build_mail_service(&pool, Arc::new(FailingMailTransports));
    let user_notif_fail = UserNotificationService::new(ChannelDispatcher::new(
        pool.clone(),
        Some(failing_mail),
        &env,
        false,
        "https://oneuptime.test",
    ));
    let sr_deps_fail = ShiftReminderDeps {
        pool: &pool,
        oncall_store: oncall_store.as_ref(),
        notifications: &user_notif_fail,
        public_base_url: "https://oneuptime.test",
        cache: Some(&cache),
    };
    let stats_inflight = run_shift_reminder_sweep(&sr_deps_fail, now, &|| false).await?;
    assert_eq!(stats_inflight.sent, 0);

    // Make the ledger row stale (claimedAt = now - 25m) -> Claim::Reclaimed -> failing mail -> release_claim + delete_ledger_row!
    sqlx::query(r#"UPDATE "UserOnCallShiftReminderLog" SET "claimedAt" = $2 WHERE "_id" = $1"#)
        .bind(log_row_id)
        .bind(now - ChronoDuration::minutes(25))
        .execute(&pool)
        .await?;
    let _stats_reclaim_fail = run_shift_reminder_sweep(&sr_deps_fail, now, &|| false).await?;
    on_their_way::finish().await;

    // Now run with a working mail transport -> sends & stamps sentAt!
    let sent_counter = Arc::new(AtomicUsize::new(0));
    let ok_mail = build_mail_service(
        &pool,
        Arc::new(CountingMailTransports {
            sent: Arc::clone(&sent_counter),
        }),
    );
    let user_notif_ok = UserNotificationService::new(ChannelDispatcher::new(
        pool.clone(),
        Some(ok_mail),
        &env,
        false,
        "https://oneuptime.test",
    ));
    let sr_deps_ok = ShiftReminderDeps {
        pool: &pool,
        oncall_store: oncall_store.as_ref(),
        notifications: &user_notif_ok,
        public_base_url: "https://oneuptime.test",
        cache: Some(&cache),
    };
    let _stats_sent = run_shift_reminder_sweep(&sr_deps_ok, now, &|| false).await?;
    on_their_way::finish().await;
    // Second sweep immediately after hits Claim::AlreadySent!
    let stats_again = run_shift_reminder_sweep(&sr_deps_ok, now, &|| false).await?;
    assert_eq!(stats_again.sent, 0);

    // 4. record_on_call.rs: schedule_on_call_policies_for_record_at with AI hold rule + archived policy across record kinds!
    let ai_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentOnCallRule"
           ("_id", "version", "projectId", "name", "isEnabled", "whenToPage", "aiHoldTimeInMinutes",
            "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'AI First Rule', TRUE, 'After OneUptime AI', 10, 'System', NOW(), NOW())"#,
    )
    .bind(ai_rule_id)
    .bind(s.project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentOnCallRuleOnCallDutyPolicy" ("incidentOnCallRuleId", "onCallDutyPolicyId")
           VALUES ($1, $2), ($1, $3)"#,
    )
    .bind(ai_rule_id)
    .bind(policy_id)
    .bind(archived_policy_id)
    .execute(&pool)
    .await?;

    let roc_inc = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'AI Hold Incident', $5, $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(roc_inc)
    .bind(s.project_id)
    .bind(s.inc_created)
    .bind(s.inc_sev_crit)
    .bind(format!("inc-{}", uid_short(roc_inc)))
    .execute(&pool)
    .await?;

    let scheduled = schedule_on_call_policies_for_record_at(
        &pool,
        TriggeredRecordKind::Incident,
        s.project_id,
        roc_inc,
        now,
    )
    .await?;
    assert!(scheduled.claimed_start);
    assert!(!scheduled.execution_log_ids.is_empty());

    // Attach policy directly to Alert, IncidentEpisode, AlertEpisode and schedule each!
    sqlx::query(
        r#"INSERT INTO "AlertOnCallDutyPolicy" ("alertId", "onCallDutyPolicyId") VALUES ($1, $2)"#,
    )
    .bind(open_alert)
    .bind(policy_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentEpisodeOnCallDutyPolicy" ("incidentEpisodeId", "onCallDutyPolicyId") VALUES ($1, $2)"#,
    )
    .bind(open_iep)
    .bind(policy_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertEpisodeOnCallDutyPolicy" ("alertEpisodeId", "onCallDutyPolicyId") VALUES ($1, $2)"#,
    )
    .bind(open_aep)
    .bind(policy_id)
    .execute(&pool)
    .await?;

    for (kind, rid) in [
        (TriggeredRecordKind::Alert, open_alert),
        (TriggeredRecordKind::IncidentEpisode, open_iep),
        (TriggeredRecordKind::AlertEpisode, open_aep),
    ] {
        let res =
            schedule_on_call_policies_for_record_at(&pool, kind, s.project_id, rid, now).await?;
        assert!(res.claimed_start);
    }

    Ok(())
}

// ============================================================================
// Test 3: monitor_pause/edits, hooks/records/{helpers,episodes}, hooks/user_overrides
// ============================================================================
#[tokio::test]
async fn wave10_monitor_edits_hooks_records_episodes_and_overrides_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(10_000));
    let svc = build_hooked_service_with_cache(&pool, Some(Arc::clone(&cache)))?;
    let root = InteractionProps::root();
    let now = Utc::now();

    // 1. monitor_pause/edits.rs: Open Incident created without changeMonitorStatusToId, then updated to hold monitor1!
    let inc_tbl = find_table("Incident").ok_or("Incident missing")?;
    let inc_row = svc
        .create(
            inc_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "title": "Monitor Edit Incident",
                "currentIncidentStateId": s.inc_created,
                "incidentSeverityId": s.inc_sev_crit,
            }))?,
            &root,
            Vec::new(),
        )
        .await?;
    let inc_id = Uuid::parse_str(
        inc_row
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("inc id")?,
    )?;

    // Mark Incident.holdsMonitors = FALSE before editing so apply_incident_edit runs record_holds_monitors!
    sqlx::query(r#"UPDATE "Incident" SET "holdsMonitors" = FALSE WHERE "_id" = $1"#)
        .bind(inc_id)
        .execute(&pool)
        .await?;

    svc.update_one_by_id(
        inc_tbl,
        inc_id,
        serde_json::from_value(json!({
            "changeMonitorStatusToId": s.mon_down,
            "monitors": [s.monitor1],
        }))?,
        None,
        &root,
    )
    .await?;

    // 2. Ongoing ScheduledMaintenance updated to change status & swap monitors -> apply_event_edit!
    let sm_tbl = find_table("ScheduledMaintenance").ok_or("ScheduledMaintenance missing")?;
    let sm_row = svc
        .create(
            sm_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "title": "DB Migration Window",
                "currentScheduledMaintenanceStateId": s.sm_ongoing,
                "startsAt": (now - ChronoDuration::minutes(10)).to_rfc3339(),
                "endsAt": (now + ChronoDuration::minutes(50)).to_rfc3339(),
                "changeMonitorStatusToId": s.mon_down,
                "monitors": [s.monitor1],
            }))?,
            &root,
            Vec::new(),
        )
        .await?;
    let sm_id = Uuid::parse_str(
        sm_row
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("sm id")?,
    )?;
    // Move ScheduledMaintenance into Ongoing state so apply_event_edit sees is_holding = true!
    sqlx::query(
        r#"UPDATE "ScheduledMaintenance" SET "currentScheduledMaintenanceStateId" = $2 WHERE "_id" = $1"#,
    )
    .bind(sm_id)
    .bind(s.sm_ongoing)
    .execute(&pool)
    .await?;

    // Resolving inc_id while sm_id is STILL ongoing on monitor1 hits monitor_pause.rs L736-739 & L772-780!
    release_monitors_on_incident_resolve(&svc, &pool, s.project_id, inc_id, now, None).await?;

    // Trying to change changeMonitorStatusToId on an ongoing maintenance is refused!
    let status_edit_err = svc
        .update_one_by_id(
            sm_tbl,
            sm_id,
            serde_json::from_value(json!({
                "changeMonitorStatusToId": s.mon_op,
            }))?,
            None,
            &root,
        )
        .await;
    assert!(status_edit_err.is_err());

    // Swapping monitors while ongoing runs apply_event_edit (give_monitors_back + hold_monitors_in_maintenance)!
    svc.update_one_by_id(
        sm_tbl,
        sm_id,
        serde_json::from_value(json!({
            "monitors": [s.monitor2],
        }))?,
        None,
        &root,
    )
    .await?;

    // 3. hooks/records/helpers.rs: Non-root user with CreateIncident ONLY (no CreateAlertStateTimeline)
    //    trying to create Incident with acknowledgeLinkedAlerts = true -> NotAuthorized!
    let alert_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Linked Alert', $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(alert_id)
    .bind(s.project_id)
    .bind(s.alert_created)
    .bind(s.alert_sev_crit)
    .execute(&pool)
    .await?;

    let limited_props = non_root_props(
        s.project_id,
        s.user1,
        &[
            "CreateIncident",
            "ReadAlert",
            "ReadIncidentState",
            "ReadAlertState",
        ],
    );
    let mut limited_cb = CreateBy::new(
        serde_json::from_value(json!({
            "projectId": s.project_id,
            "title": "No Ack Perm Incident",
            "currentIncidentStateId": s.inc_created,
            "incidentSeverityId": s.inc_sev_crit,
            "alerts": [alert_id],
        }))?,
        limited_props,
    );
    limited_cb
        .misc_data_props
        .insert("alertIdsToLink".to_string(), json!([alert_id]));
    limited_cb
        .misc_data_props
        .insert("acknowledgeAlertsToLink".to_string(), json!(true));
    let err = svc.create_with(inc_tbl, limited_cb).await;
    assert!(matches!(err, Err(DbError::NotAuthorized(_))));

    // 4. hooks/records/episodes.rs:
    //    - ObjectID-wrapped incidentIdsToAdd (L199-207)
    //    - limitIncidentsToOneEpisode conflict with 2 & 3 incidents (singular & plural L250-257)
    //    - unreachable private incident refusal for non-root caller (L417-427)
    sqlx::query(r#"UPDATE "Project" SET "limitIncidentsToOneEpisode" = TRUE WHERE "_id" = $1"#)
        .bind(s.project_id)
        .execute(&pool)
        .await?;

    let mut extra_incs = Vec::new();
    for i in 0..3 {
        let r = svc
            .create(
                inc_tbl,
                serde_json::from_value(json!({
                    "projectId": s.project_id,
                    "title": format!("Ep Member {i}"),
                    "currentIncidentStateId": s.inc_created,
                    "incidentSeverityId": s.inc_sev_minor,
                }))?,
                &root,
                Vec::new(),
            )
            .await?;
        extra_incs.push(Uuid::parse_str(
            r.record
                .get("_id")
                .and_then(Value::as_str)
                .ok_or("extra inc id")?,
        )?);
    }

    let ep_tbl = find_table("IncidentEpisode").ok_or("IncidentEpisode missing")?;
    let mut obj_cb = CreateBy::new(
        serde_json::from_value(json!({
            "projectId": s.project_id,
            "title": "ObjectID Episode",
            "currentIncidentStateId": s.inc_created,
        }))?,
        InteractionProps::root(),
    );
    obj_cb.misc_data_props.insert(
        "incidentIdsToAdd".to_string(),
        json!([
            { "_type": "ObjectID", "value": extra_incs[0] },
            { "_type": "ObjectID", "value": extra_incs[1] },
            { "_type": "ObjectID", "value": extra_incs[2] },
        ]),
    );
    let _ep_ok = svc.create_with(ep_tbl, obj_cb).await?;

    let mut conflict2_cb = CreateBy::new(
        serde_json::from_value(json!({
            "projectId": s.project_id,
            "title": "Conflict 2",
            "currentIncidentStateId": s.inc_created,
        }))?,
        InteractionProps::root(),
    );
    conflict2_cb.misc_data_props.insert(
        "incidentIdsToAdd".to_string(),
        json!([extra_incs[0], extra_incs[1]]),
    );
    assert!(svc.create_with(ep_tbl, conflict2_cb).await.is_err());

    let mut conflict3_cb = CreateBy::new(
        serde_json::from_value(json!({
            "projectId": s.project_id,
            "title": "Conflict 3",
            "currentIncidentStateId": s.inc_created,
        }))?,
        InteractionProps::root(),
    );
    conflict3_cb.misc_data_props.insert(
        "incidentIdsToAdd".to_string(),
        json!([extra_incs[0], extra_incs[1], extra_incs[2]]),
    );
    assert!(svc.create_with(ep_tbl, conflict3_cb).await.is_err());

    let priv_inc = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "isPrivate", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Private Team2 Inc', $5, $3, $4, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(priv_inc)
    .bind(s.project_id)
    .bind(s.inc_created)
    .bind(s.inc_sev_crit)
    .bind(format!("inc-{}", uid_short(priv_inc)))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerUser" ("_id", "version", "projectId", "incidentId", "userId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(priv_inc)
    .bind(s.user1)
    .execute(&pool)
    .await?;

    let priv_props = non_root_props(
        s.project_id,
        s.user1,
        &[
            "CreateIncidentEpisode",
            "CreateIncidentEpisodeMember",
            "ReadIncident",
            "ReadIncidentState",
            "ReadIncidentSeverity",
        ],
    );
    let mut priv_cb = CreateBy::new(
        serde_json::from_value(json!({
            "projectId": s.project_id,
            "title": "Private Ep Attempt",
            "currentIncidentStateId": s.inc_created,
        }))?,
        priv_props,
    );
    priv_cb
        .misc_data_props
        .insert("incidentIdsToAdd".to_string(), json!([priv_inc]));
    let priv_err = svc.create_with(ep_tbl, priv_cb).await;
    assert!(priv_err.is_err());

    // 5. hooks/user_overrides.rs: non-root create/delete + overlapping precedence sort + next-in-rotation update!
    let policy_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Override Pol', $3, 'System', NOW(), NOW())"#,
    )
    .bind(policy_id)
    .bind(s.project_id)
    .bind(format!("ovp-{}", uid_short(policy_id)))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'ProjectAdmin', FALSE, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(s.team1)
    .execute(&pool)
    .await?;

    let ov_tbl = find_table("OnCallDutyPolicyUserOverride").ok_or("override table missing")?;
    let ov_props = non_root_props(
        s.project_id,
        s.user1,
        &[
            "ProjectAdmin",
            "CreateOnCallDutyPolicyUserOverride",
            "ReadOnCallDutyPolicyUserOverride",
            "EditOnCallDutyPolicyUserOverride",
            "DeleteOnCallDutyPolicyUserOverride",
        ],
    );
    let ov1 = svc
        .create(
            ov_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "overrideUserId": s.user1,
                "startsAt": (now + ChronoDuration::hours(2)).to_rfc3339(),
                "endsAt": (now + ChronoDuration::hours(6)).to_rfc3339(),
            }))?,
            &ov_props,
            Vec::new(),
        )
        .await?;
    let ov1_id = Uuid::parse_str(
        ov1.record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("ov1 id")?,
    )?;

    let ov2 = svc
        .create(
            ov_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "onCallDutyPolicyId": policy_id,
                "overrideUserId": s.user1,
                "routeAlertsToUserId": s.user2,
                "startsAt": (now + ChronoDuration::hours(3)).to_rfc3339(),
                "endsAt": (now + ChronoDuration::hours(5)).to_rfc3339(),
            }))?,
            &ov_props,
            Vec::new(),
        )
        .await?;
    let ov2_id = Uuid::parse_str(
        ov2.record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("ov2 id")?,
    )?;

    svc.update_one_by_id(
        ov_tbl,
        ov1_id,
        serde_json::from_value(json!({ "routeAlertsToUserId": s.user2 }))?,
        None,
        &ov_props,
    )
    .await?;

    svc.delete_one_by_id(ov_tbl, ov2_id, false, &ov_props)
        .await?;
    svc.delete_one_by_id(ov_tbl, ov1_id, false, &ov_props)
        .await?;

    Ok(())
}

// ============================================================================
// Test 4: who_is_told/{levels,people}, rules/{sla_reminders,label_privacy,owner_runbook,alert_incident,mod}, custom_channel_actions
// ============================================================================
#[tokio::test]
async fn wave10_who_is_told_rules_sla_and_custom_channel_actions_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let now = Utc::now();
    let svc = build_hooked_service(&pool)?;
    let state = build_domain_state(&pool, svc.clone(), now);

    // 1. who_is_told/levels.rs: LevelReader Debug + pageNextInRotation = TRUE (2-user -> user2; 1-user -> NobodyNextInRotation)
    let policy_id = Uuid::new_v4();
    let rule_id = Uuid::new_v4();
    let sched_two = Uuid::new_v4();
    let sched_one = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'NextRot Pol', $3, 'System', NOW(), NOW())"#,
    )
    .bind(policy_id)
    .bind(s.project_id)
    .bind(format!("nrp-{}", uid_short(policy_id)))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId", "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'L1', 1, 5, 'System', NOW(), NOW())"#,
    )
    .bind(rule_id)
    .bind(s.project_id)
    .bind(policy_id)
    .execute(&pool)
    .await?;

    for (sid, users) in [
        (sched_two, vec![s.user1, s.user2]),
        (sched_one, vec![s.user1]),
    ] {
        let lid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Sched', $3, 'System', NOW(), NOW())"#,
        )
        .bind(sid)
        .bind(s.project_id)
        .bind(format!("nrs-{}", uid_short(sid)))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyScheduleLayer"
               ("_id", "version", "projectId", "onCallDutyPolicyScheduleId", "name", "order",
                "startsAt", "handOffTime", "rotation", "restrictionTimes",
                "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'L1', 1, $4, $4, $5, $6, 'System', NOW(), NOW())"#,
        )
        .bind(lid)
        .bind(s.project_id)
        .bind(sid)
        .bind(now - ChronoDuration::hours(1))
        .bind(json!({"_type": "Recurring", "value": {"intervalType": "Day", "intervalCount": {"_type": "PositiveNumber", "value": 1}}}))
        .bind(json!({"_type": "RestrictionTimes", "value": {"restictionType": "None", "dayRestrictionTimes": null, "weeklyRestrictionTimes": []}}))
        .execute(&pool)
        .await?;
        for (idx, uid) in users.into_iter().enumerate() {
            sqlx::query(
                r#"INSERT INTO "OnCallDutyPolicyScheduleLayerUser"
                   ("_id", "version", "projectId", "onCallDutyPolicyScheduleId", "onCallDutyPolicyScheduleLayerId", "userId", "order",
                    "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, 'System', NOW(), NOW())"#,
            )
            .bind(Uuid::new_v4())
            .bind(s.project_id)
            .bind(sid)
            .bind(lid)
            .bind(uid)
            .bind((idx + 1) as i32)
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyEscalationRuleSchedule"
               ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                "onCallDutyPolicyScheduleId", "pageNextInRotation", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, TRUE, 'System', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(s.project_id)
        .bind(policy_id)
        .bind(rule_id)
        .bind(sid)
        .execute(&pool)
        .await?;
    }

    let mut reader = LevelReader::new(&pool, &state, s.project_id, now);
    assert!(format!("{reader:?}").contains("LevelReader"));
    let level = reader.read_level(policy_id, rule_id, 1).await?;
    let paged: Vec<&str> = level
        .targets
        .iter()
        .map(|target| target.user_id.as_str())
        .collect();
    assert_eq!(paged, vec![s.user2.to_string()]);
    assert_eq!(
        level.not_paged,
        vec![NotPaged::NobodyNextInRotation("Sched".to_string())]
    );

    // 2. who_is_told/people.rs: read_fallback_channels across broken Slack workspace, unverified admin SMS, WhatsApp, Webhook
    sqlx::query(
        r#"INSERT INTO "UserSlack" ("_id", "version", "projectId", "userId", "slackUserId", "isVerified", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'U12345', TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(s.user1)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserMicrosoftTeams" ("_id", "version", "projectId", "userId", "microsoftTeamsUserId", "isVerified", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'T12345', TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(s.user1)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken"
           ("_id", "version", "projectId", "workspaceType", "authToken", "workspaceProjectId", "miscData", "brokenSince",
            "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Slack', 'xoxb-broken', 'W123', '{}'::jsonb, NOW(), 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CustomNotificationChannel"
           ("_id", "version", "name", "transport", "secret", "mqttRetain", "isEnabled", "pageEveryoneByDefault",
            "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, 'GlobalBridge', 'Webhook', 'sec', FALSE, TRUE, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;

    let fb1 =
        read_fallback_channels(&pool, s.project_id, s.user1, true, true, &HashSet::new()).await?;
    assert!(!fb1.channels.contains(&Channel::Slack));
    assert!(fb1.channels.contains(&Channel::MicrosoftTeams));

    sqlx::query(
        r#"UPDATE "Project" SET "enableSmsNotifications" = TRUE, "enableWhatsAppNotifications" = TRUE WHERE "_id" = $1"#,
    )
    .bind(s.project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "UserSMS" ("_id", "version", "projectId", "userId", "phone", "verificationCode", "isVerified", "isAddedByAdmin", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, '+15550001111', '123456', FALSE, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(s.user2)
    .execute(&pool)
    .await?;
    let fb2 =
        read_fallback_channels(&pool, s.project_id, s.user2, true, false, &HashSet::new()).await?;
    assert_eq!(fb2.channels, vec![Channel::Sms]);

    sqlx::query(
        r#"INSERT INTO "UserWhatsApp" ("_id", "version", "projectId", "userId", "phone", "verificationCode", "isVerified", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, '+15550002222', '123456', TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(s.user_no_name)
    .execute(&pool)
    .await?;
    let fb3 = read_fallback_channels(
        &pool,
        s.project_id,
        s.user_no_name,
        false,
        false,
        &HashSet::new(),
    )
    .await?;
    assert_eq!(fb3.channels, vec![Channel::WhatsApp]);

    sqlx::query(
        r#"INSERT INTO "UserWebhook" ("_id", "version", "projectId", "userId", "name", "webhookUrl", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'My Hook', 'https://hooks.example.test/u', 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(s.user_blank)
    .execute(&pool)
    .await?;
    let fb4 = read_fallback_channels(
        &pool,
        s.project_id,
        s.user_blank,
        false,
        false,
        &HashSet::new(),
    )
    .await?;
    assert_eq!(fb4.channels, vec![Channel::Webhook]);

    // 3. rules/sla_reminders.rs: ScheduledMaintenance stopRemindersOnState=("ongoing", "ended") + future startsAt with remindWhileScheduled=FALSE!
    let sm_future = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance"
           ("_id", "version", "projectId", "title", "slug", "currentScheduledMaintenanceStateId",
            "startsAt", "endsAt", "enableReminders", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Future Maint', $6, $3, $4, $5, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(sm_future)
    .bind(s.project_id)
    .bind(s.sm_sched)
    .bind(now + ChronoDuration::hours(2))
    .bind(now + ChronoDuration::hours(4))
    .bind(format!("sm-{}", uid_short(sm_future)))
    .execute(&pool)
    .await?;

    let sm_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceReminderRule"
           ("_id", "version", "projectId", "name", "order", "isEnabled",
            "reminderIntervalInMinutes", "stopRemindersOnState", "remindWhileScheduled",
            "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'SM Rule', 1, TRUE, 30, 'ongoing', FALSE, 'System', NOW(), NOW())"#,
    )
    .bind(sm_rule_id)
    .bind(s.project_id)
    .execute(&pool)
    .await?;

    let next_sched = refresh_reminder_schedule(
        &pool,
        ReminderRecordKind::ScheduledMaintenance,
        s.project_id,
        sm_future,
        now,
    )
    .await?;
    assert!(next_sched.is_some_and(|t| t > now + ChronoDuration::hours(2)));

    sqlx::query(
        r#"UPDATE "ScheduledMaintenance" SET "currentScheduledMaintenanceStateId" = $2 WHERE "_id" = $1"#,
    )
    .bind(sm_future)
    .bind(s.sm_ongoing)
    .execute(&pool)
    .await?;
    let next_ongoing = refresh_reminder_schedule(
        &pool,
        ReminderRecordKind::ScheduledMaintenance,
        s.project_id,
        sm_future,
        now,
    )
    .await?;
    assert!(next_ongoing.is_none());

    sqlx::query(
        r#"UPDATE "ScheduledMaintenanceReminderRule" SET "stopRemindersOnState" = 'ended' WHERE "_id" = $1"#,
    )
    .bind(sm_rule_id)
    .execute(&pool)
    .await?;
    let next_until_ended = refresh_reminder_schedule(
        &pool,
        ReminderRecordKind::ScheduledMaintenance,
        s.project_id,
        sm_future,
        now,
    )
    .await?;
    assert!(next_until_ended.is_some());

    // 4. rules/label_privacy.rs (inheritLabelsFromMonitors) + rules/owner_runbook.rs (inheritOwnersFromMonitors) + rules/mod.rs (AlertEpisode) + rules/alert_incident.rs (order-matched severity)
    sqlx::query(r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2)"#)
        .bind(s.monitor1)
        .bind(s.mon_label)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorOwnerTeam" ("_id", "version", "projectId", "monitorId", "teamId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(s.monitor1)
    .bind(s.team1)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorOwnerUser" ("_id", "version", "projectId", "monitorId", "userId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(s.monitor1)
    .bind(s.user1)
    .execute(&pool)
    .await?;

    let svc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Checkout Svc', $3, 'System', NOW(), NOW())"#,
    )
    .bind(svc_id)
    .bind(s.project_id)
    .bind(format!("svc-{}", uid_short(svc_id)))
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "ServiceLabel" ("serviceId", "labelId") VALUES ($1, $2)"#)
        .bind(svc_id)
        .bind(s.label1)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentLabelRule"
           ("_id", "version", "projectId", "name", "isEnabled", "inheritLabelsFromMonitors", "inheritLabelsFromServices",
            "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Inherit Mon+Svc Labels', TRUE, TRUE, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentOwnerRule"
           ("_id", "version", "projectId", "name", "isEnabled", "inheritOwnersFromMonitors",
            "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Inherit Mon Owners', TRUE, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .execute(&pool)
    .await?;

    let rule_inc = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Mon Inherit Inc', $5, $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(rule_inc)
    .bind(s.project_id)
    .bind(s.inc_created)
    .bind(s.inc_sev_crit)
    .bind(format!("inc-{}", uid_short(rule_inc)))
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(rule_inc)
        .bind(s.monitor1)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "IncidentService" ("incidentId", "serviceId") VALUES ($1, $2)"#)
        .bind(rule_inc)
        .bind(svc_id)
        .execute(&pool)
        .await?;

    let lbl_added = apply_label_rules(
        &pool,
        &svc,
        RuleRecordKind::Incident,
        s.project_id,
        rule_inc,
    )
    .await?;
    assert!(lbl_added >= 1);
    let own_added = apply_owner_rules(
        &pool,
        &svc,
        RuleRecordKind::Incident,
        s.project_id,
        rule_inc,
        None,
    )
    .await?;
    assert!(own_added >= 2);

    // AlertEpisode label rule evaluation hits RuleRecordKind::AlertEpisode in rules/mod.rs!
    let aep_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertEpisode" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Alert Ep Subject', $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(aep_id)
    .bind(s.project_id)
    .bind(s.alert_created)
    .bind(s.alert_sev_minor)
    .execute(&pool)
    .await?;
    let aep_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertEpisodeLabelRule" ("_id", "version", "projectId", "name", "isEnabled", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'AEp Label', TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(aep_rule_id)
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertEpisodeLabelRuleLabelToAdd" ("alertEpisodeLabelRuleId", "labelId") VALUES ($1, $2)"#,
    )
    .bind(aep_rule_id)
    .bind(s.label1)
    .execute(&pool)
    .await?;
    let aep_lbl_added = apply_label_rules(
        &pool,
        &svc,
        RuleRecordKind::AlertEpisode,
        s.project_id,
        aep_id,
    )
    .await?;
    assert!(aep_lbl_added >= 1);

    // AlertIncidentRule with incidentSeverityId = NULL -> matches alert_sev_minor (order 2) to inc_sev_minor (order 2)!
    sqlx::query(
        r#"INSERT INTO "AlertIncidentRule"
           ("_id", "version", "projectId", "name", "order", "isEnabled",
            "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Order Sev Match', 1, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    let ord_alert = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Minor Alert', $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(ord_alert)
    .bind(s.project_id)
    .bind(s.alert_created)
    .bind(s.alert_sev_minor)
    .execute(&pool)
    .await?;
    let air = evaluate_alert_incident_rules(
        &pool,
        &svc,
        SECRET,
        &DashboardUrl::default(),
        s.project_id,
        ord_alert,
        now,
    )
    .await?;
    assert!(matches!(air, AlertIncidentRuleResult::DeclaredIncident(_)));

    // 5. custom_channel_actions.rs: Escalate when user not paged (NotPaged), Resolve on project with NO resolved state!
    let custom_ch = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CustomNotificationChannel" ("_id", "version", "name", "transport", "secret", "mqttRetain", "isEnabled", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, 'ActionBridge', 'Webhook', 'sec', FALSE, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(custom_ch)
    .execute(&pool)
    .await?;

    let sign_tok = |nid: Uuid| -> TestResult<String> {
        Ok(ou_crypto::sign_hs256_jwt(
            &json!({
                "purpose": CUSTOM_CHANNEL_ACTION_TOKEN_PURPOSE,
                "notification": nid.to_string(),
                "exp": (now + ChronoDuration::hours(1)).timestamp()
            }),
            SECRET,
        )?)
    };

    let exec_id = Uuid::new_v4();
    let uocl_id = Uuid::new_v4();
    let tl_not_paged = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'Executing', 'running', 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(exec_id)
    .bind(s.project_id)
    .bind(policy_id)
    .bind(rule_inc)
    .execute(&pool)
    .await?;
    let exec_tl1 =
        insert_exec_timeline(&pool, s.project_id, policy_id, rule_id, exec_id, s.user2).await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $8, $6, $7, 'Executing', 'running', 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(uocl_id)
    .bind(s.project_id)
    .bind(policy_id)
    .bind(rule_id)
    .bind(exec_id)
    .bind(s.user2)
    .bind(rule_inc)
    .bind(exec_tl1)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLogTimeline" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userNotificationLogId", "userId", "customNotificationChannelId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $10, $6, $7, $8, $9, 'Sent', 'ok', 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(tl_not_paged)
    .bind(s.project_id)
    .bind(policy_id)
    .bind(rule_id)
    .bind(exec_id)
    .bind(uocl_id)
    .bind(s.user2)
    .bind(custom_ch)
    .bind(rule_inc)
    .bind(exec_tl1)
    .execute(&pool)
    .await?;

    let tok_esc = sign_tok(tl_not_paged)?;
    let esc_ans1 = act_custom_channel(
        &state,
        &tl_not_paged.to_string(),
        "escalate",
        Some(&tok_esc),
    )
    .await?;
    assert_eq!(esc_ans1.result, CustomChannelActionResult::Escalated);
    let esc_ans2 = act_custom_channel(
        &state,
        &tl_not_paged.to_string(),
        "escalate",
        Some(&tok_esc),
    )
    .await?;
    assert_eq!(esc_ans2.result, CustomChannelActionResult::NotEscalated);

    // Resolve on a project with NO resolved IncidentState -> BadData("Resolved state not found...")!
    let no_res_proj = Uuid::new_v4();
    let no_res_state = Uuid::new_v4();
    let no_res_sev = Uuid::new_v4();
    let no_res_inc = Uuid::new_v4();
    let no_res_pol = Uuid::new_v4();
    let no_res_rule = Uuid::new_v4();
    let no_res_exec = Uuid::new_v4();
    let no_res_uocl = Uuid::new_v4();
    let no_res_tl = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, 'NoRes', $2, 'System', NOW(), NOW())"#,
    )
    .bind(no_res_proj)
    .bind(format!("nr-{}", uid_short(no_res_proj)))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Created', $3, '#ef4444', 1, TRUE, FALSE, FALSE, 'System', NOW(), NOW())"#,
    )
    .bind(no_res_state)
    .bind(no_res_proj)
    .bind(format!("nrs-{}", uid_short(no_res_state)))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Crit', $3, '#ef4444', 1, 'System', NOW(), NOW())"#,
    )
    .bind(no_res_sev)
    .bind(no_res_proj)
    .bind(format!("nrsv-{}", uid_short(no_res_sev)))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'NoRes Inc', $5, $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(no_res_inc)
    .bind(no_res_proj)
    .bind(no_res_state)
    .bind(no_res_sev)
    .bind(format!("inc-{}", uid_short(no_res_inc)))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'NRP', $3, 'System', NOW(), NOW())"#,
    )
    .bind(no_res_pol)
    .bind(no_res_proj)
    .bind(format!("nrp2-{}", uid_short(no_res_pol)))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId", "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'L1', 1, 5, 'System', NOW(), NOW())"#,
    )
    .bind(no_res_rule)
    .bind(no_res_proj)
    .bind(no_res_pol)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'Executing', 'running', 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(no_res_exec)
    .bind(no_res_proj)
    .bind(no_res_pol)
    .bind(no_res_inc)
    .execute(&pool)
    .await?;
    let exec_tl2 = insert_exec_timeline(
        &pool,
        no_res_proj,
        no_res_pol,
        no_res_rule,
        no_res_exec,
        s.user1,
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $8, $6, $7, 'Executing', 'running', 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(no_res_uocl)
    .bind(no_res_proj)
    .bind(no_res_pol)
    .bind(no_res_rule)
    .bind(no_res_exec)
    .bind(s.user1)
    .bind(no_res_inc)
    .bind(exec_tl2)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLogTimeline" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userNotificationLogId", "userId", "customNotificationChannelId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $10, $6, $7, $8, $9, 'Sent', 'ok', 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(no_res_tl)
    .bind(no_res_proj)
    .bind(no_res_pol)
    .bind(no_res_rule)
    .bind(no_res_exec)
    .bind(no_res_uocl)
    .bind(s.user1)
    .bind(custom_ch)
    .bind(no_res_inc)
    .bind(exec_tl2)
    .execute(&pool)
    .await?;

    let tok_res = sign_tok(no_res_tl)?;
    let res_err =
        act_custom_channel(&state, &no_res_tl.to_string(), "resolve", Some(&tok_res)).await;
    assert!(res_err.is_err());

    Ok(())
}
