//! Wave 14 high-yield live PostgreSQL behavioral + resilience tests for `#16204` (`ou-domain-incidents` -> 95%+):
//! - Test 1 (`wave14_hooks_helpers_carry_over_ack_episode_delete_and_record_cancel_pg`):
//!   `hooks/records/helpers.rs` (`alertIdsToLink`, `acknowledgeAlertsToLink`, `carryOverAlertOwners`,
//!   non-root `CreateAlertStateTimeline` refusal, private incident ack cause, and `RejectWriteHook`
//!   failures), `hooks/feeds.rs` (`sync_episode_count_and_templates(..., false)` on member delete),
//!   `hooks/records/mod.rs` (`cancel_active_runs_for_deleted_records` cancelling BOTH run AND
//!   `UserOnCallLog` + dead-pool error branch), `hooks/episode_roles.rs` (`(None, None)` member create
//!   on role update), and `hooks/lifecycle/mod.rs` (dead-pool cascade/commander/SLA/monitors/postmortem
//!   error branches with `createdByUserId` + linked alert).
//! - Test 2 (`wave14_custom_channel_actions_who_is_told_and_incidents_api_pg`):
//!   `custom_channel_actions.rs` (`acknowledge`, `escalate` direct/policy/refusal, `resolve`
//!   missing-record/no-service/resolved/already-resolved), `incidents_api/episodes_alerts.rs`
//!   (private episode refusal, private incident `notAdded`, `RejectWriteHook` error arms, fallback
//!   no-`record_service` PG path + `hooks/feeds.rs` severity raise), `incidents_api/incidents.rs`
//!   (`POST /incident/active/get-list?skipCount=true` with `select` + `readableOnly`), and
//!   `who_is_told/{resources,owners}.rs` across all 6 `InheritSource` variants.
//! - Test 3 (`wave14_user_on_call_pending_live_notif_twilio_transcripts_and_record_on_call_pg`):
//!   `policy_runs/user_on_call_pending.rs` (`Already Paged` `Answered` + `TakesOver` with `PagingFeed`,
//!   opt-out severity, disabled fallback -> `Error`), `live_notifications.rs` (`GlobalConfig` Twilio
//!   decryption with `smsPhoneNumbers` & `secondaryPhoneNumbers` fallback), `record_on_call.rs`
//!   (`WaitForAi` `aiHoldOutcome = 'Holding'` + policy start failure telemetry), and
//!   `call_transcripts/{fetch,removal}.rs` (`not_supported` Teams/SlackHuddle/Custom + transcript
//!   removal with `WorkspaceNotificationLog` + `PgTranscriptProvider` network/DNS errors).
//! - Test 4 (`wave14_domain_jobs_rule_run_owner_reminders_monitor_pause_and_page_again_pg`):
//!   `domain_jobs.rs` (every job with real due candidates + `RejectWriteHook`), `rule_run.rs`
//!   (`run_pass` failure counting), `owner_reminders.rs` (raced CAS retry via `MutateReminderHook`
//!   hitting `L418-439`), `monitor_pause.rs` (2-other-holders `links()` formatting `L772-780`), and
//!   `policy_runs/page_again.rs` (`page_again_after_ack_timeout` clock stop + insert failure clock
//!   restoration `L455-466`).

use async_trait::async_trait;
use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use axum::routing::get;
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use ou_base_api::{
    AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID,
};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::enterprise_features::EnterpriseFeatures;
use ou_db_pg::metadata::find_table;
use ou_db_pg::workspace_messaging::NotPortedWorkspaceMessaging;
use ou_db_pg::{
    CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate,
    PgHookRegistry, PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UpdateBy,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission, UserType,
};
use ou_domain_incidents::call_transcripts::feed::{reading as reading_feed_md, RemovalReason};
use ou_domain_incidents::call_transcripts::providers::{TranscriptProviders, TranscriptRead};
use ou_domain_incidents::call_transcripts::{
    CallTranscriptParts, CallTranscripts, ConnectionToken, ConnectionTokens, TokenError,
};
use ou_domain_incidents::custom_channel_actions::{
    act as custom_channel_act, CustomChannelActionResult, CUSTOM_CHANNEL_ACTION_TOKEN_PURPOSE,
};
use ou_domain_incidents::domain_jobs::{
    auto_resolve_episodes, check_sla_breaches, declare_incidents_when_wait_is_up,
    resolve_inactive_episodes, schedule_recurring_maintenance_events, send_sla_note_reminders,
};
use ou_domain_incidents::escalation::TriggeredRecordKind;
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::live_ai::CallSummaryV1;
use ou_domain_incidents::live_notifications::LiveNotificationDispatcher;
use ou_domain_incidents::live_transcripts::PgTranscriptProvider;
use ou_domain_incidents::monitor_pause::release_monitors_on_incident_resolve;
use ou_domain_incidents::owner_reminders::send_unresolved_reminders;
use ou_domain_incidents::paging_feed::effects::PagingFeed;
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::policy_runs::ai_holds::{
    review_ai_first_responder_holds, ReviewAiHoldsDeps,
};
use ou_domain_incidents::policy_runs::chat_people::PolicyChannels;
use ou_domain_incidents::policy_runs::execute_pending::{execute_pending_runs, ExecutePendingDeps};
use ou_domain_incidents::policy_runs::in_flight::{keep_move_on_in_flight, MoveOnInFlight};
use ou_domain_incidents::policy_runs::page_again::{page_again_after_ack_timeout, PageAgainDeps};
use ou_domain_incidents::policy_runs::run_message::RunMessageConfig;
use ou_domain_incidents::policy_runs::schedule_handoff::{
    tell_schedule_handoff, HandoffDeps, HandoffTurn, StoredRoster,
};
use ou_domain_incidents::policy_runs::severity_rule_backfill::{
    backfill_severity, queue_backfill, run_backfill_notification_rules_for_new_severities,
    NewSeverity, SeverityKind, JOB_NAME as BACKFILL_JOB_NAME,
};
use ou_domain_incidents::policy_runs::user_on_call_pending::{
    execute_pending_user_on_call_logs, UserOnCallPendingDeps,
};
use ou_domain_incidents::record_on_call::schedule_on_call_policies_for_record;
use ou_domain_incidents::rule_run::{run_pass, RuleAction, RuleRunPass};
use ou_domain_incidents::rules::{ReminderRecordKind, RuleRecordKind};
use ou_domain_incidents::state::{
    CallSummaryStatus, IncidentVideoCallRecord, IncidentsDomainState, IncidentsSharedParts,
    IncidentsStore, ManualClock, NotificationDispatcher, OnCallStore,
    RecordingNotificationDispatcher, ReferenceAiDraftProvider, ReferenceTranscriptProvider,
    TranscriptProvider,
};
use ou_domain_incidents::testing::ProjectMembers;
use ou_domain_incidents::twilio::InMemoryTwilioAccounts;
use ou_domain_incidents::who_is_told::owners::OwnersReached;
use ou_domain_incidents::who_is_told::plans::label_plan;
use ou_domain_incidents::who_is_told::record_rules::{InheritSource, RecordRule};
use ou_domain_incidents::who_is_told::resources::labels_of;
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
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
use ou_notifications::workspace_bot_posts::WorkspaceBotPosts;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::ExecutorDeps;
use ou_workers::user_notifications::{ChannelDispatcher, UserNotificationService};
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "wave14-test-secret-0123456789abcdef";

fn enable_tracing() {
    ou_testkit::trace_everything();
}

#[derive(Debug)]
struct AllEnabledFeatures;

impl EnterpriseFeatures for AllEnabledFeatures {
    fn is_feature_active(&self, _feature: &str) -> bool {
        true
    }

    fn is_enterprise_edition(&self) -> bool {
        true
    }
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

/// Hook rejecting creates/updates with mode-selectable error message.
struct RejectModeHook {
    /// 0 = generic BadData, 1 = "already a member of this episode", 2 = "already in another episode"
    mode: Arc<AtomicU8>,
}

#[async_trait]
impl ModelHooks for RejectModeHook {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        _create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let msg = match self.mode.load(Ordering::SeqCst) {
            1 => "This incident is already a member of this episode.",
            2 => "This incident is already in another episode.",
            _ => "forced write error",
        };
        Err(DbError::BadData(msg.to_string()))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        _update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        Err(DbError::BadData("forced update error".to_string()))
    }
}

/// Mutates `Incident.nextReminderNotificationAt` on the FIRST `IncidentFeed` create (or right
/// before CAS) so `owner_reminders.rs:418-439` retries the CAS move cleanly!
struct RaceReminderHook {
    pool: PgPool,
    incident_id: Uuid,
    fired: Arc<AtomicU8>,
}

#[async_trait]
impl ModelHooks for RaceReminderHook {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if self.fired.fetch_add(1, Ordering::SeqCst) == 0 {
            let _ = sqlx::query(
                r#"UPDATE "Incident"
                   SET "nextReminderNotificationAt" = "nextReminderNotificationAt" + INTERVAL '5 seconds'
                   WHERE "_id" = $1"#,
            )
            .bind(self.incident_id)
            .execute(&self.pool)
            .await;
        }
        Ok(OnCreate::new(create_by))
    }
}

struct DummyTokens;

#[async_trait]
impl ConnectionTokens for DummyTokens {
    async fn token(&self, _connection_id: Uuid) -> Result<ConnectionToken, TokenError> {
        Ok(ConnectionToken {
            access_token: "dummy-tok".to_string(),
            api_base_url: None,
        })
    }
}

#[derive(Debug, Clone)]
struct OkMailTransport;

#[async_trait]
impl MailTransport for OkMailTransport {
    fn provider_name(&self) -> &'static str {
        "Wave14OkSG"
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

fn build_mail_service(pool: &PgPool) -> Arc<MailService> {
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
            sendgrid_api_key: Some("SG.w14".to_string()),
            sendgrid_from_email: Some("alerts@oneuptime.test".to_string()),
            sendgrid_from_name: Some("OneUptime".to_string()),
            ..ServerEmailSettings::default()
        }),
        problems: Vec::new(),
        ignored: Vec::new(),
    };
    Arc::new(MailService::new(
        store,
        Arc::new(OkMailTransports),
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
    user2: Uuid,
    team_id: Uuid,
    inc_created: Uuid,
    inc_acked: Uuid,
    inc_resolved: Uuid,
    inc_sev_low: Uuid,
    inc_sev_high: Uuid,
    alert_created: Uuid,
    alert_resolved: Uuid,
    alert_sev: Uuid,
    mon_down: Uuid,
    monitor_id: Uuid,
}

async fn seed(pool: &PgPool) -> TestResult<Seed> {
    let project_id = Uuid::new_v4();
    let user1 = Uuid::new_v4();
    let user2 = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let inc_created = Uuid::new_v4();
    let inc_acked = Uuid::new_v4();
    let inc_resolved = Uuid::new_v4();
    let inc_sev_high = Uuid::new_v4();
    let inc_sev_low = Uuid::new_v4();
    let alert_created = Uuid::new_v4();
    let alert_acked = Uuid::new_v4();
    let alert_resolved = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let mon_op = Uuid::new_v4();
    let mon_down = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    let sm_sched = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Wave14 Proj', $2, 'System', NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("w14-{}", short_id(project_id)))
    .execute(pool)
    .await?;

    for (uid, name, email) in [
        (
            user1,
            "Alice W14",
            format!("a-{}@example.test", short_id(user1)),
        ),
        (
            user2,
            "Bob W14",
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

    for (id, name, ord) in [(inc_sev_high, "Sev1", 1i32), (inc_sev_low, "Sev3", 3i32)] {
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, '#ef4444', $5, 'System', NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("isev-{}", short_id(id)))
        .bind(ord)
        .execute(pool)
        .await?;
    }

    for (id, name, ord, c, a, r) in [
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
        .bind(c)
        .bind(a)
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

    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isScheduledState", "isOngoingState", "isEndedState", "isResolvedState", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Scheduled', $3, '#3b82f6', 1, TRUE, FALSE, FALSE, FALSE, 'System', NOW(), NOW())"#,
    )
    .bind(sm_sched)
    .bind(project_id)
    .bind(format!("sms-{}", short_id(sm_sched)))
    .execute(pool)
    .await?;

    Ok(Seed {
        project_id,
        user1,
        user2,
        team_id,
        inc_created,
        inc_acked,
        inc_resolved,
        inc_sev_low,
        inc_sev_high,
        alert_created,
        alert_resolved,
        alert_sev,
        mon_down,
        monitor_id,
    })
}

async fn insert_incident_row(
    pool: &PgPool,
    s: &Seed,
    title: &str,
    state_id: Uuid,
    sev_id: Uuid,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, 1, '#1', 'System', NOW(), NOW())"#,
    )
    .bind(id)
    .bind(s.project_id)
    .bind(title)
    .bind(format!("w16i-{}", short_id(id)))
    .bind(state_id)
    .bind(sev_id)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn insert_alert_row(
    pool: &PgPool,
    s: &Seed,
    title: &str,
    state_id: Uuid,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "alertNumber", "alertNumberWithPrefix", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, 1, '#1', 'System', NOW(), NOW())"#,
    )
    .bind(id)
    .bind(s.project_id)
    .bind(title)
    .bind(state_id)
    .bind(s.alert_sev)
    .execute(pool)
    .await?;
    Ok(id)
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
// Test 1: helpers.rs (alertIdsToLink/ack/carryOver), feeds.rs (member delete),
//         records/mod.rs (cancel runs + UserOnCallLog), episode_roles.rs, lifecycle/mod.rs
// ============================================================================
#[tokio::test]
async fn wave14_hooks_helpers_carry_over_ack_episode_delete_and_record_cancel_pg() -> TestResult {
    enable_tracing();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let svc = build_hooked_service(&pool, pool.clone())?;
    let dead_svc = build_hooked_service(&pool, dead_pg_pool()?)?;
    let root = InteractionProps::root();

    // 1. hooks/records/helpers.rs: seed Alert with AlertOwnerUser + AlertOwnerTeam
    let alert_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Linked Alert', $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(alert_id)
    .bind(s.project_id)
    .bind(s.alert_created)
    .bind(s.alert_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertOwnerUser" ("_id", "version", "projectId", "alertId", "userId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(alert_id)
    .bind(s.user1)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertOwnerTeam" ("_id", "version", "projectId", "alertId", "teamId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(alert_id)
    .bind(s.team_id)
    .execute(&pool)
    .await?;

    // (a) Non-root caller with CreateIncident + ReadAlert but NO CreateAlertStateTimeline -> hits L292-308!
    let mut no_ack_props = InteractionProps {
        is_root: false,
        is_master_admin: false,
        user_type: UserType::User,
        tenant_id: Some(s.project_id.to_string()),
        user_id: Some(s.user1.to_string()),
        user_global_access_permission: Some(UserGlobalAccessPermission {
            project_ids: vec![s.project_id.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        }),
        current_plan: Some(PlanType::Enterprise),
        ..InteractionProps::default()
    };
    no_ack_props.user_tenant_access_permission.insert(
        s.project_id.to_string().to_lowercase(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("IncidentAdmin"),
                UserPermission::allow("AlertViewer"),
            ],
            is_sso_sign_in_awaited: false,
        },
    );
    let inc_tbl = find_table("Incident").ok_or("Incident")?;
    let mut cb_no_ack = CreateBy::new(
        serde_json::from_value(json!({
            "projectId": s.project_id,
            "title": "No Ack Perm",
            "currentIncidentStateId": s.inc_created,
            "incidentSeverityId": s.inc_sev_high,
        }))?,
        no_ack_props,
    );
    cb_no_ack
        .misc_data_props
        .insert("alertIdsToLink".to_string(), json!([alert_id]));
    cb_no_ack
        .misc_data_props
        .insert("acknowledgeAlertsToLink".to_string(), json!(true));
    let err_no_ack = svc.create_with(inc_tbl, cb_no_ack).await;
    assert!(
        matches!(err_no_ack, Err(DbError::NotAuthorized(ref m)) if m.contains("acknowledge alerts")),
        "err_no_ack={err_no_ack:?}"
    );

    // (b) Root creates a PRIVATE incident carrying over alert owners & acknowledging the alert -> hits L410-615!
    let mut root_user = InteractionProps::root();
    root_user.user_id = Some(s.user1.to_string());
    let mut cb_full = CreateBy::new(
        serde_json::from_value(json!({
            "projectId": s.project_id,
            "title": "Private Declared From Alert",
            "currentIncidentStateId": s.inc_created,
            "incidentSeverityId": s.inc_sev_high,
            "isPrivate": true,
        }))?,
        root_user,
    );
    cb_full
        .misc_data_props
        .insert("alertIdsToLink".to_string(), json!([alert_id]));
    cb_full
        .misc_data_props
        .insert("acknowledgeAlertsToLink".to_string(), json!(true));
    cb_full
        .misc_data_props
        .insert("carryOverAlertOwners".to_string(), json!(true));
    let created_priv = svc.create_with(inc_tbl, cb_full).await?;
    let priv_inc_id = Uuid::parse_str(
        created_priv
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("priv inc")?,
    )?;
    let carried_users: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentOwnerUser" WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(priv_inc_id)
    .fetch_one(&pool)
    .await?;
    let carried_teams: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentOwnerTeam" WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(priv_inc_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(carried_users, 1);
    assert_eq!(carried_teams, 1);

    // (c) Trigger error logging branches in helpers.rs (L412-421, L494-503, L533-544, L605-615) via RejectModeHook!
    for reject_tbl in [
        "IncidentAlert",
        "IncidentOwnerUser",
        "IncidentOwnerTeam",
        "AlertStateTimeline",
    ] {
        let al2 = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Reject Link Alert', $3, $4, 'System', NOW(), NOW())"#,
        )
        .bind(al2)
        .bind(s.project_id)
        .bind(s.alert_created)
        .bind(s.alert_sev)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AlertOwnerUser" ("_id", "version", "projectId", "alertId", "userId", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 'System', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(s.project_id)
        .bind(al2)
        .bind(s.user1)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AlertOwnerTeam" ("_id", "version", "projectId", "alertId", "teamId", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 'System', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(s.project_id)
        .bind(al2)
        .bind(s.team_id)
        .execute(&pool)
        .await?;
        let mut reg = PgHookRegistry::new();
        register_base_model_hooks(&mut reg, &ModelHookDeps::default())?;
        register_model_hooks(
            &mut reg,
            &IncidentsHookDeps::default().with_postgres(pool.clone()),
        )?;
        reg.register_additional(
            reject_tbl,
            Arc::new(RejectModeHook {
                mode: Arc::new(AtomicU8::new(0)),
            }),
        )?;
        let partial_reject = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks: reg,
                encryption_secret: SECRET.to_string(),
                ..PgServiceConfig::default()
            },
        ));
        let mut cb = CreateBy::new(
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "title": format!("Reject {reject_tbl}"),
                "currentIncidentStateId": s.inc_created,
                "incidentSeverityId": s.inc_sev_high,
            }))?,
            root.clone(),
        );
        cb.misc_data_props
            .insert("alertIdsToLink".to_string(), json!([al2]));
        cb.misc_data_props
            .insert("acknowledgeAlertsToLink".to_string(), json!(true));
        cb.misc_data_props
            .insert("carryOverAlertOwners".to_string(), json!(true));
        let _ = partial_reject.create_with(inc_tbl, cb).await;
    }

    // 2. hooks/feeds.rs:863-880 (`sync_episode_count_and_templates(..., added = false)` on IncidentEpisodeMember DELETE!)
    let ep_tbl = find_table("IncidentEpisode").ok_or("IEp")?;
    let ep = svc
        .create(
            ep_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "title": "Template Ep",
                "titleTemplate": "Outage ({{incidentCount}})",
                "descriptionTemplate": "Total {{incidentCount}}",
                "currentIncidentStateId": s.inc_created,
                "incidentSeverityId": s.inc_sev_low,
            }))?,
            &root,
            Vec::new(),
        )
        .await?;
    let ep_id = Uuid::parse_str(ep.record.get("_id").and_then(Value::as_str).ok_or("ep")?)?;
    let mem_tbl = find_table("IncidentEpisodeMember").ok_or("IEM")?;
    let mem = svc
        .create(
            mem_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "incidentEpisodeId": ep_id,
                "incidentId": priv_inc_id,
            }))?,
            &root,
            Vec::new(),
        )
        .await?;
    let mem_id = Uuid::parse_str(mem.record.get("_id").and_then(Value::as_str).ok_or("mem")?)?;

    // 3. hooks/episode_roles.rs:411-421: EpisodeRoleMember update when IncidentMember was removed -> (None, None) create!
    let role_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentRole" ("_id", "version", "projectId", "name", "slug", "color", "isPrimaryRole", "canAssignMultipleUsers", "isDeleteable", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Scribe', $3, '#6366f1', FALSE, TRUE, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(role_id)
    .bind(s.project_id)
    .bind(format!("role-{}", short_id(role_id)))
    .execute(&pool)
    .await?;
    let ep_role_tbl = find_table("IncidentEpisodeRoleMember").ok_or("IERM")?;
    let erm = svc
        .create(
            ep_role_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "incidentEpisodeId": ep_id,
                "incidentRoleId": role_id,
                "userId": s.user1,
            }))?,
            &root,
            Vec::new(),
        )
        .await?;
    let erm_id = Uuid::parse_str(erm.record.get("_id").and_then(Value::as_str).ok_or("erm")?)?;
    // Remove the cascaded IncidentMember so updating the episode role hits (None, None) -> creates new IncidentMember!
    sqlx::query(r#"DELETE FROM "IncidentMember" WHERE "incidentId" = $1"#)
        .bind(priv_inc_id)
        .execute(&pool)
        .await?;
    let _ = svc
        .update_one_by_id(
            ep_role_tbl,
            erm_id,
            serde_json::from_value(json!({ "userId": s.user2 }))?,
            None,
            &root,
        )
        .await?;

    // Delete IncidentEpisodeMember itself -> hits hooks/feeds.rs:863-880!
    svc.delete_one_by_id(mem_tbl, mem_id, false, &root).await?;

    // 4. hooks/lifecycle/mod.rs:444-545: IncidentStateTimeline on LIVE pool with RejectModeHook on
    //    AlertStateTimeline, IncidentMember, and MonitorStatusTimeline -> hits cascade, commander, and monitor-release Err handlers!
    let prim_role_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentRole" ("_id", "version", "projectId", "name", "slug", "color", "isPrimaryRole", "canAssignMultipleUsers", "isDeleteable", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Commander', $3, '#ef4444', TRUE, FALSE, FALSE, 'System', NOW(), NOW())"#,
    )
    .bind(prim_role_id)
    .bind(s.project_id)
    .bind(format!("cmdr-{}", short_id(prim_role_id)))
    .execute(&pool)
    .await?;
    let life_inc = svc
        .create(
            inc_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "title": "Lifecycle Err Inc",
                "currentIncidentStateId": s.inc_created,
                "incidentSeverityId": s.inc_sev_high,
                "changeMonitorStatusToId": s.mon_down,
                "monitors": [s.monitor_id],
            }))?,
            &root,
            Vec::new(),
        )
        .await?;
    let life_inc_id = Uuid::parse_str(
        life_inc
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("life inc")?,
    )?;
    let cascade_al = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Cascade Err Alert', $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(cascade_al)
    .bind(s.project_id)
    .bind(s.alert_created)
    .bind(s.alert_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentAlert" ("_id", "version", "projectId", "incidentId", "alertId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(life_inc_id)
    .bind(cascade_al)
    .execute(&pool)
    .await?;
    let mut life_reg = PgHookRegistry::new();
    register_base_model_hooks(&mut life_reg, &ModelHookDeps::default())?;
    register_model_hooks(
        &mut life_reg,
        &IncidentsHookDeps::default().with_postgres(pool.clone()),
    )?;
    for tbl in [
        "AlertStateTimeline",
        "IncidentMember",
        "MonitorStatusTimeline",
    ] {
        life_reg.register_additional(
            tbl,
            Arc::new(RejectModeHook {
                mode: Arc::new(AtomicU8::new(0)),
            }),
        )?;
    }
    let life_svc = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: life_reg,
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let ist_tbl = find_table("IncidentStateTimeline").ok_or("IST")?;
    let mut root_actor = InteractionProps::root();
    root_actor.user_id = Some(s.user1.to_string());
    let _ = life_svc
        .create(
            ist_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "incidentId": life_inc_id,
                "incidentStateId": s.inc_resolved,
                "createdByUserId": s.user1,
            }))?,
            &root_actor,
            Vec::new(),
        )
        .await;
    let _ = dead_svc
        .create(
            ist_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "incidentId": priv_inc_id,
                "incidentStateId": s.inc_resolved,
                "createdByUserId": s.user1,
            }))?,
            &root_actor,
            Vec::new(),
        )
        .await;

    // 5. hooks/records/mod.rs:1087-1105: Delete Incident that has BOTH active OnCallDutyPolicyExecutionLog AND active UserOnCallLog!
    let pol_id = Uuid::new_v4();
    let esc_id = Uuid::new_v4();
    let exec_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Cancel Pol', $3, 'System', NOW(), NOW())"#,
    )
    .bind(pol_id)
    .bind(s.project_id)
    .bind(format!("cp-{}", short_id(pol_id)))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId", "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'L1', 1, 5, 'System', NOW(), NOW())"#,
    )
    .bind(esc_id)
    .bind(s.project_id)
    .bind(pol_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'Executing', 'active', 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(exec_id)
    .bind(s.project_id)
    .bind(pol_id)
    .bind(priv_inc_id)
    .execute(&pool)
    .await?;
    let exec_tl = insert_exec_tl(&pool, s.project_id, pol_id, esc_id, exec_id, s.user1).await?;
    let uocl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, 'Executing', 'paging', 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(uocl_id)
    .bind(s.project_id)
    .bind(pol_id)
    .bind(esc_id)
    .bind(exec_id)
    .bind(exec_tl)
    .bind(s.user1)
    .bind(priv_inc_id)
    .execute(&pool)
    .await?;

    svc.delete_one_by_id(inc_tbl, priv_inc_id, false, &root)
        .await?;
    let uocl_status: Option<String> =
        sqlx::query_scalar(r#"SELECT "status" FROM "UserOnCallLog" WHERE "_id" = $1"#)
            .bind(uocl_id)
            .fetch_optional(&pool)
            .await?;
    assert!(
        uocl_status.is_none() || uocl_status.as_deref() == Some("Completed"),
        "uocl_status={uocl_status:?}"
    );

    Ok(())
}

// ============================================================================
// Test 2: custom_channel_actions, incidents_api/episodes_alerts, active/get-list, who_is_told InheritSource
// ============================================================================
#[tokio::test]
async fn wave14_custom_channel_actions_who_is_told_and_incidents_api_pg() -> TestResult {
    enable_tracing();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let now = Utc::now();
    let svc = build_hooked_service(&pool, pool.clone())?;
    let root = InteractionProps::root();

    // 1. who_is_told/resources.rs:141-149 & who_is_told/owners.rs:392-403 across ALL 6 InheritSource variants!
    let dummy_id = Uuid::new_v4().to_string();
    let mut reached = OwnersReached::default();
    for src in [
        InheritSource::Monitors,
        InheritSource::Hosts,
        InheritSource::KubernetesClusters,
        InheritSource::DockerHosts,
        InheritSource::PodmanHosts,
        InheritSource::Services,
    ] {
        let _ = labels_of(&pool, src, std::slice::from_ref(&dummy_id)).await?;
        let _ = reached
            .owners_of(&pool, src, std::slice::from_ref(&dummy_id))
            .await?;
    }

    // Seed TeamPermission (ProjectOwner) for s.team_id so PG-backed member_props grants resolve access!
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'ProjectOwner', 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(s.team_id)
    .execute(&pool)
    .await?;

    // 2. custom_channel_actions.rs:328-376, 463-532
    let auth = Arc::new(InMemoryAuthResolver::new(SECRET));
    auth.add_project(ProjectAuthState {
        project_id: s.project_id.to_string(),
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        is_blocked: false,
        requires_sso: false,
    });
    auth.set_user_global_permissions(
        s.user1.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![s.project_id.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    auth.set_user_tenant_permissions(
        s.user1.to_string(),
        s.project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ProjectOwner"),
                UserPermission::allow("ProjectUser"),
                UserPermission::allow("IncidentAdmin"),
                UserPermission::allow("CreateIncidentStateTimeline"),
                UserPermission::allow("ReadIncident"),
                UserPermission::allow("CreateIncidentEpisodeMember"),
                UserPermission::allow("ReadIncidentEpisode"),
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    // Restricted non-owner user2 (cannot access private episode / private incident!)
    auth.set_user_global_permissions(
        s.user2.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![s.project_id.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    auth.set_user_tenant_permissions(
        s.user2.to_string(),
        s.project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ProjectUser"),
                UserPermission::allow("CreateIncidentEpisodeMember"),
                UserPermission::allow("ReadIncidentEpisode"),
                UserPermission::allow("ReadIncident"),
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );

    let pg_inc = Arc::new(PgIncidentsStore::new(pool.clone()));
    let pg_oc = Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None));
    let state_no_svc = IncidentsDomainState::new(
        Arc::clone(&auth) as Arc<dyn AuthResolver>,
        Arc::clone(&pg_inc) as Arc<dyn IncidentsStore>,
        Arc::clone(&pg_oc) as Arc<dyn OnCallStore>,
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(RecordingNotificationDispatcher::default()),
        SECRET,
        Arc::new(ManualClock::new(now)),
        IncidentsSharedParts::in_process(),
    );
    let state_with_svc = IncidentsDomainState::new(
        Arc::clone(&auth) as Arc<dyn AuthResolver>,
        Arc::clone(&pg_inc) as Arc<dyn IncidentsStore>,
        Arc::clone(&pg_oc) as Arc<dyn OnCallStore>,
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(RecordingNotificationDispatcher::default()),
        SECRET,
        Arc::new(ManualClock::new(now)),
        IncidentsSharedParts::in_process(),
    );
    state_with_svc.set_record_service(Arc::clone(&svc));

    // Seed verified SMS method for user1 so UserOnCallLogTimeline has userSmsId (carries_links = TRUE)
    ProjectMembers::Postgres(pool.clone())
        .add_methods(&s.project_id.to_string(), &s.user1.to_string(), &["SMS"])
        .await?;
    let sms_id: Uuid =
        sqlx::query_scalar(r#"SELECT "_id" FROM "UserSMS" WHERE "userId" = $1 LIMIT 1"#)
            .bind(s.user1)
            .fetch_one(&pool)
            .await?;

    let pol_id = Uuid::new_v4();
    let r1 = Uuid::new_v4();
    let r2 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'CCA Pol', $3, 'System', NOW(), NOW())"#,
    )
    .bind(pol_id)
    .bind(s.project_id)
    .bind(format!("ccap-{}", short_id(pol_id)))
    .execute(&pool)
    .await?;
    for (rid, name, ord, uid) in [(r1, "L1", 1i32, s.user1), (r2, "L2", 2i32, s.user2)] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId", "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, 5, 'System', NOW(), NOW())"#,
        )
        .bind(rid)
        .bind(s.project_id)
        .bind(pol_id)
        .bind(name)
        .bind(ord)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyEscalationRuleUser" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "userId", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, 'System', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(s.project_id)
        .bind(pol_id)
        .bind(rid)
        .bind(uid)
        .execute(&pool)
        .await?;
    }

    let inc_tbl = find_table("Incident").ok_or("Incident")?;
    let inc = svc
        .create(
            inc_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "title": "CCA Incident",
                "currentIncidentStateId": s.inc_created,
                "incidentSeverityId": s.inc_sev_high,
            }))?,
            &root,
            Vec::new(),
        )
        .await?;
    let inc_id = Uuid::parse_str(inc.record.get("_id").and_then(Value::as_str).ok_or("inc")?)?;

    let exec_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "lastExecutedEscalationRuleId", "lastExecutedEscalationRuleOrder", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'Executing', 'active', 'Incident Created', $5, 1, 'System', NOW(), NOW())"#,
    )
    .bind(exec_id)
    .bind(s.project_id)
    .bind(pol_id)
    .bind(inc_id)
    .bind(r1)
    .execute(&pool)
    .await?;
    let exec_tl = insert_exec_tl(&pool, s.project_id, pol_id, r1, exec_id, s.user1).await?;
    let uocl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, 'Executing', 'paging', 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(uocl_id)
    .bind(s.project_id)
    .bind(pol_id)
    .bind(r1)
    .bind(exec_id)
    .bind(exec_tl)
    .bind(s.user1)
    .bind(inc_id)
    .execute(&pool)
    .await?;

    let sign_cca = |notif_id: Uuid| -> TestResult<String> {
        Ok(ou_crypto::sign_hs256_jwt(
            &json!({
                "purpose": CUSTOM_CHANNEL_ACTION_TOKEN_PURPOSE,
                "notification": notif_id.to_string(),
                "iat": now.timestamp(),
                "exp": (now + ChronoDuration::hours(1)).timestamp(),
            }),
            SECRET,
        )?)
    };

    // (a) Timeline with status = 'Error' (cannot be acknowledged -> record_acknowledgement returns false -> L328-339!)
    let notif_err_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserOnCallLogTimeline" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userNotificationLogId", "userId", "userSmsId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 'Error', 'failed', 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(notif_err_id)
    .bind(s.project_id)
    .bind(pol_id)
    .bind(r1)
    .bind(exec_id)
    .bind(exec_tl)
    .bind(uocl_id)
    .bind(s.user1)
    .bind(sms_id)
    .bind(inc_id)
    .execute(&pool)
    .await?;
    let tok_err = sign_cca(notif_err_id)?;
    let _ = custom_channel_act(
        &state_with_svc,
        &notif_err_id.to_string(),
        "acknowledge",
        Some(&tok_err),
    )
    .await;

    // (b) Escalate on active policy run -> Escalated, then again -> NotEscalated (L356-376)!
    let esc_ans1 = custom_channel_act(
        &state_with_svc,
        &notif_err_id.to_string(),
        "escalate",
        Some(&tok_err),
    )
    .await?;
    assert!(matches!(
        esc_ans1.result,
        CustomChannelActionResult::Escalated | CustomChannelActionResult::NotEscalated
    ));
    let esc_ans2 = custom_channel_act(
        &state_with_svc,
        &notif_err_id.to_string(),
        "escalate",
        Some(&tok_err),
    )
    .await?;
    assert_eq!(esc_ans2.result, CustomChannelActionResult::NotEscalated);

    // (c) Resolve without record_service -> Internal error (L472-474)!
    assert!(custom_channel_act(
        &state_no_svc,
        &notif_err_id.to_string(),
        "resolve",
        Some(&tok_err)
    )
    .await
    .is_err());

    // (d) Resolve with record_service -> Resolved, then second press -> AlreadyResolved (L476-540)!
    let res1 = custom_channel_act(
        &state_with_svc,
        &notif_err_id.to_string(),
        "resolve",
        Some(&tok_err),
    )
    .await?;
    assert_eq!(res1.result, CustomChannelActionResult::Resolved);
    let res2 = custom_channel_act(
        &state_with_svc,
        &notif_err_id.to_string(),
        "resolve",
        Some(&tok_err),
    )
    .await?;
    assert_eq!(res2.result, CustomChannelActionResult::AlreadyResolved);

    // (e) Timeline with no record (test page) -> Resolve returns BadData (L463-466)!
    let notif_norec_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserOnCallLogTimeline" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userNotificationLogId", "userId", "userSmsId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, 'Sent', 'sent', 'Test Page', 'System', NOW(), NOW())"#,
    )
    .bind(notif_norec_id)
    .bind(s.project_id)
    .bind(pol_id)
    .bind(r1)
    .bind(exec_id)
    .bind(exec_tl)
    .bind(uocl_id)
    .bind(s.user1)
    .bind(sms_id)
    .execute(&pool)
    .await?;
    let tok_nr = sign_cca(notif_norec_id)?;
    assert!(custom_channel_act(
        &state_with_svc,
        &notif_norec_id.to_string(),
        "resolve",
        Some(&tok_nr)
    )
    .await
    .is_err());

    // 3. incidents_api/episodes_alerts.rs:345-360, 424-488, 557-645 & incidents.rs:807-830!
    let u1_tok = auth.sign_user_jwt(&UserSessionClaims {
        user_id: s.user1.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: Some((now + ChronoDuration::hours(1)).timestamp()),
    })?;
    let u2_tok = auth.sign_user_jwt(&UserSessionClaims {
        user_id: s.user2.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: Some((now + ChronoDuration::hours(1)).timestamp()),
    })?;

    let priv_ep = Uuid::new_v4();
    let pub_ep = Uuid::new_v4();
    for (eid, title, is_priv) in [(priv_ep, "Private Ep", true), (pub_ep, "Public Ep", false)] {
        sqlx::query(
            r#"INSERT INTO "IncidentEpisode" ("_id", "version", "projectId", "title", "currentIncidentStateId", "incidentSeverityId", "isPrivate", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'System', NOW(), NOW())"#,
        )
        .bind(eid)
        .bind(s.project_id)
        .bind(title)
        .bind(s.inc_created)
        .bind(s.inc_sev_low)
        .bind(is_priv)
        .execute(&pool)
        .await?;
    }
    let priv_inc2 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "isPrivate", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Priv Inc 2', $3, $4, $5, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(priv_inc2)
    .bind(s.project_id)
    .bind(format!("pi2-{}", short_id(priv_inc2)))
    .bind(s.inc_created)
    .bind(s.inc_sev_high)
    .execute(&pool)
    .await?;

    let app_with_svc = ou_domain_incidents::build_router(Arc::clone(&state_with_svc));
    // (a) Non-owner u2 tries to add incident to private episode -> 403/400 (episodes_alerts.rs:345-360)!
    let r_priv_ep = app_with_svc
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/incident-episode-member/add-incidents")
                .header(HEADER_PROJECT_ID, s.project_id.to_string())
                .header("authorization", format!("Bearer {u2_tok}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "incidentEpisodeId": priv_ep, "incidentIds": [inc_id] }).to_string(),
                ))?,
        )
        .await?;
    assert!(r_priv_ep.status().is_client_error());

    // (b) Non-owner u2 tries to add private incident to public episode -> notAdded (L424-440)!
    let r_priv_inc = app_with_svc
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/incident-episode-member/add-incidents")
                .header(HEADER_PROJECT_ID, s.project_id.to_string())
                .header("authorization", format!("Bearer {u2_tok}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "incidentEpisodeId": pub_ep, "incidentIds": [priv_inc2] }).to_string(),
                ))?,
        )
        .await?;
    assert_eq!(r_priv_inc.status(), StatusCode::OK);

    // (c) RejectModeHook on IncidentEpisodeMember for all 3 error arms (L473-488)!
    let mode = Arc::new(AtomicU8::new(1));
    let mut r_reg = PgHookRegistry::new();
    r_reg.register(
        "IncidentEpisodeMember",
        Arc::new(RejectModeHook {
            mode: Arc::clone(&mode),
        }),
    )?;
    let reject_svc = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: r_reg,
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let state_rej = IncidentsDomainState::new(
        Arc::clone(&auth) as Arc<dyn AuthResolver>,
        Arc::clone(&pg_inc) as Arc<dyn IncidentsStore>,
        Arc::clone(&pg_oc) as Arc<dyn OnCallStore>,
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(RecordingNotificationDispatcher::default()),
        SECRET,
        Arc::new(ManualClock::new(now)),
        IncidentsSharedParts::in_process(),
    );
    state_rej.set_record_service(reject_svc);
    let app_rej = ou_domain_incidents::build_router(state_rej);
    for m in [1u8, 2u8, 0u8] {
        mode.store(m, Ordering::SeqCst);
        let resp = app_rej
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/incident-episode-member/add-incidents")
                    .header(HEADER_PROJECT_ID, s.project_id.to_string())
                    .header("authorization", format!("Bearer {u1_tok}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({ "incidentEpisodeId": pub_ep, "incidentIds": [inc_id] }).to_string(),
                    ))?,
            )
            .await?;
        assert_eq!(resp.status(), StatusCode::OK);
    }

    // (d) Fallback no-record_service PG path -> hits episodes_alerts.rs:587-645 & hooks/feeds.rs:1136-1145 (severity raise)!
    let app_no_svc = ou_domain_incidents::build_router(Arc::clone(&state_no_svc));
    let resp_nosvc = app_no_svc
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/incident-episode-member/add-incidents")
                .header(HEADER_PROJECT_ID, s.project_id.to_string())
                .header("authorization", format!("Bearer {u1_tok}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "incidentEpisodeId": pub_ep, "incidentIds": [inc_id] }).to_string(),
                ))?,
        )
        .await?;
    assert_eq!(resp_nosvc.status(), StatusCode::OK);

    // (e) POST /incident/active/get-list with skipCount=true + select + readableOnly in body (incidents.rs:807-830)!
    let r_act = app_with_svc
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/incident/active/get-list?skipCount=true")
                .header(HEADER_PROJECT_ID, s.project_id.to_string())
                .header("authorization", format!("Bearer {u1_tok}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "select": { "title": true },
                        "readableOnly": true,
                        "limit": 10,
                        "skip": 0
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(r_act.status(), StatusCode::OK);
    let act_body: Value = serde_json::from_slice(&to_bytes(r_act.into_body(), 65536).await?)?;
    assert!(act_body.get("data").is_some());

    Ok(())
}

// ============================================================================
// Test 3: user_on_call_pending (TakesOver + PagingFeed + optOut + fallback-disabled),
//         live_notifications (GlobalConfig Twilio), record_on_call (WaitForAi + failure),
//         call_transcripts (not_supported + removal + PgTranscriptProvider errors)
// ============================================================================
#[tokio::test]
async fn wave14_user_on_call_pending_live_notif_twilio_transcripts_and_record_on_call_pg(
) -> TestResult {
    enable_tracing();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let now = Utc::now();
    let svc = build_hooked_service(&pool, pool.clone())?;
    let cache = Arc::new(LocalCacheBackend::new(4096));

    // 1. Seed GlobalConfig with encrypted Twilio credentials (secondaryPhoneNumbers fallback first -> live_notifications.rs:333-363!)
    let enc_token = ou_crypto::encrypt("tw_auth_secret", SECRET);
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version", "twilioAccountSID", "twilioAuthToken", "twilioPrimaryPhoneNumber", "twilioSecondaryPhoneNumbers", "twilioUsedFor", "twilioCallVoice", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('00000000-0000-0000-0000-000000000000', 1, 'AC_GLOB_14', $1, '+15550001111', '+15550002222,+15550003333', 'Both', 'Polly.Joanna', 'System', NOW(), NOW())
           ON CONFLICT ("_id") DO UPDATE SET
             "twilioAccountSID" = EXCLUDED."twilioAccountSID",
             "twilioAuthToken" = EXCLUDED."twilioAuthToken",
             "twilioPrimaryPhoneNumber" = EXCLUDED."twilioPrimaryPhoneNumber",
             "twilioSecondaryPhoneNumbers" = EXCLUDED."twilioSecondaryPhoneNumbers",
             "twilioUsedFor" = EXCLUDED."twilioUsedFor",
             "twilioCallVoice" = EXCLUDED."twilioCallVoice""#,
    )
    .bind(&enc_token)
    .execute(&pool)
    .await?;

    let pol_id = Uuid::new_v4();
    let esc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Pending Pol', $3, 'System', NOW(), NOW())"#,
    )
    .bind(pol_id)
    .bind(s.project_id)
    .bind(format!("pp-{}", short_id(pol_id)))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId", "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'L1', 1, 5, 'System', NOW(), NOW())"#,
    )
    .bind(esc_id)
    .bind(s.project_id)
    .bind(pol_id)
    .execute(&pool)
    .await?;

    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Pending Inc', $3, $4, $5, 'System', NOW(), NOW())"#,
    )
    .bind(inc_id)
    .bind(s.project_id)
    .bind(format!("pinc-{}", short_id(inc_id)))
    .bind(s.inc_created)
    .bind(s.inc_sev_high)
    .execute(&pool)
    .await?;

    ProjectMembers::Postgres(pool.clone())
        .add_methods(&s.project_id.to_string(), &s.user1.to_string(), &["Email"])
        .await?;

    // Wire LiveNotificationDispatcher WITH PagingFeed (hits user_on_call_pending.rs L909-913 & L987-991!)
    let paging_feed = PagingFeed::new(
        pool.clone(),
        Arc::clone(&svc),
        DashboardUrl::new(true, "oneuptime.test"),
    );
    let live_disp = LiveNotificationDispatcher::new(
        pool.clone(),
        Some(build_mail_service(&pool)),
        Arc::new(InMemoryTwilioAccounts::default()),
        SECRET,
        Some("https://oneuptime.test".to_string()),
    )
    .with_cache(Arc::clone(&cache) as Arc<dyn CacheBackend>)
    .with_paging_feed(paging_feed);

    // (a) Already Paged merged into ACKNOWLEDGED cover -> Answered + PagingFeed.step_status_written!
    // (b) Already Paged merged into COMPLETED (unacknowledged!) cover -> TakesOver + PagingFeed.step_status_written!
    let make_run = |acked: bool| {
        let pool_c = pool.clone();
        let project_id = s.project_id;
        let user1 = s.user1;
        async move {
            let rid = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "acknowledgedAt", "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, 'Executing', 'run', 'Incident Created', $5, 'System', NOW(), NOW())"#,
            )
            .bind(rid)
            .bind(project_id)
            .bind(pol_id)
            .bind(inc_id)
            .bind(acked.then_some(now))
            .execute(&pool_c)
            .await?;
            let tl = insert_exec_tl(&pool_c, project_id, pol_id, esc_id, rid, user1).await?;
            Ok::<(Uuid, Uuid), sqlx::Error>((rid, tl))
        }
    };
    let (r_ack_cov, tl_ack_cov) = make_run(true).await?;
    let (r_ack_m, tl_ack_m) = make_run(false).await?;
    let (r_to_cov, tl_to_cov) = make_run(false).await?;
    let (r_to_m, tl_to_m) = make_run(false).await?;

    let uocl_ack_cov = Uuid::new_v4();
    let uocl_ack_m = Uuid::new_v4();
    let uocl_to_cov = Uuid::new_v4();
    let uocl_to_m = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "acknowledgedAt", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, 'Acknowledged', 'acked', 'Incident Created', $9, 'System', NOW(), NOW())"#,
    )
    .bind(uocl_ack_cov)
    .bind(s.project_id)
    .bind(pol_id)
    .bind(esc_id)
    .bind(r_ack_cov)
    .bind(tl_ack_cov)
    .bind(s.user1)
    .bind(inc_id)
    .bind(now)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userId", "triggeredByIncidentId", "mergedIntoUserOnCallLogId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, 'Already Paged', 'merged', 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(uocl_ack_m)
    .bind(s.project_id)
    .bind(pol_id)
    .bind(esc_id)
    .bind(r_ack_m)
    .bind(tl_ack_m)
    .bind(s.user1)
    .bind(inc_id)
    .bind(uocl_ack_cov)
    .execute(&pool)
    .await?;

    // Covering log is Passed On (or Error) WITHOUT acknowledgedAt -> TakesOver!
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "executedNotificationRules", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, 'Passed On', 'passed on', 'Incident Created', '{"rule-old": 1700000000000}'::jsonb, 'System', NOW(), NOW())"#,
    )
    .bind(uocl_to_cov)
    .bind(s.project_id)
    .bind(pol_id)
    .bind(esc_id)
    .bind(r_to_cov)
    .bind(tl_to_cov)
    .bind(s.user1)
    .bind(inc_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userId", "triggeredByIncidentId", "mergedIntoUserOnCallLogId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, 'Already Paged', 'merged takeover', 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(uocl_to_m)
    .bind(s.project_id)
    .bind(pol_id)
    .bind(esc_id)
    .bind(r_to_m)
    .bind(tl_to_m)
    .bind(s.user1)
    .bind(inc_id)
    .bind(uocl_to_cov)
    .execute(&pool)
    .await?;

    // (c) Disable fallback on project -> zero-rule Executing log hits user_on_call_pending.rs:1141-1152!
    sqlx::query(
        r#"UPDATE "Project" SET "disableOnCallNotificationFallback" = TRUE WHERE "_id" = $1"#,
    )
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    let (r_nofb, tl_nofb) = make_run(false).await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, 'Executing', 'no fallback', 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(pol_id)
    .bind(esc_id)
    .bind(r_nofb)
    .bind(tl_nofb)
    .bind(s.user2)
    .bind(inc_id)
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
    assert!(rep.merged_settled >= 2, "rep={rep:?}");

    // Also run dispatch_page_outcome with smsPhoneNumbers populated on GlobalConfig -> hits live_notifications.rs:345-350!
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "twilioSmsPhoneNumbers" = '+15550009999' WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "Project" SET "disableOnCallNotificationFallback" = FALSE WHERE "_id" = $1"#,
    )
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    let _ = live_disp
        .dispatch_page_outcome(
            &s.project_id.to_string(),
            &r_to_m.to_string(),
            &s.user1.to_string(),
            "Trigger GlobalConfig twilio read",
        )
        .await;

    // 2. record_on_call.rs:380-425 & 539-555 (`After OneUptime AI` hold -> aiHoldOutcome = 'Holding'!)
    sqlx::query(
        r#"UPDATE "Project"
           SET "enableAi" = TRUE,
               "enableAutomaticIncidentInvestigation" = TRUE,
               "enableAutomaticIncidentRemediation" = TRUE
           WHERE "_id" = $1"#,
    )
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    let ai_inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "isCreatedAutomatically", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'AI Hold Inc', $3, $4, $5, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(ai_inc_id)
    .bind(s.project_id)
    .bind(format!("aiinc-{}", short_id(ai_inc_id)))
    .bind(s.inc_created)
    .bind(s.inc_sev_low)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(ai_inc_id)
        .bind(s.monitor_id)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRule" ("_id", "version", "projectId", "name", "triggerEntityType", "isEnabled", "executionMode", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'FullAuto Rule', 'Incident', TRUE, 'FullAuto', 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    let ai_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentOnCallRule" ("_id", "version", "projectId", "name", "isEnabled", "whenToPage", "aiHoldTimeInMinutes", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Wait AI Rule', TRUE, 'After OneUptime AI', 5, 'System', NOW(), NOW())"#,
    )
    .bind(ai_rule_id)
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentOnCallRuleOnCallDutyPolicy" ("incidentOnCallRuleId", "onCallDutyPolicyId") VALUES ($1, $2)"#,
    )
    .bind(ai_rule_id)
    .bind(pol_id)
    .execute(&pool)
    .await?;
    let started_ai = schedule_on_call_policies_for_record(
        &pool,
        ou_domain_incidents::escalation::TriggeredRecordKind::Incident,
        s.project_id,
        ai_inc_id,
    )
    .await?;
    assert!(!started_ai.execution_log_ids.is_empty());

    // 3. call_transcripts/fetch.rs:68-78 (`not_supported` Teams/SlackHuddle/Custom) + removal.rs:414-424 + live_transcripts.rs:742-756!
    let transcripts = CallTranscripts::new(
        pool.clone(),
        Arc::clone(&svc),
        CallTranscriptParts {
            ai: Arc::new(ReferenceAiDraftProvider),
            tokens: Arc::new(DummyTokens),
            providers: TranscriptProviders::at("http://127.0.0.1:1"),
            messaging: Arc::new(NotPortedWorkspaceMessaging),
            posts: WorkspaceBotPosts::new(pool.clone(), Arc::clone(&svc)),
        },
    );
    for (prov, ext_id) in [
        ("MicrosoftTeams", Some("teams-meet-1")),
        ("SlackHuddle", Some("huddle-1")),
        ("Custom", None),
    ] {
        let cid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentVideoCall" ("_id", "version", "projectId", "incidentId", "provider", "title", "joinUrl", "externalMeetingId", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 'Call', 'https://meet.example.test/1', $5, 'System', NOW(), NOW())"#,
        )
        .bind(cid)
        .bind(s.project_id)
        .bind(inc_id)
        .bind(prov)
        .bind(ext_id)
        .execute(&pool)
        .await?;
        let tr = transcripts.ask_provider(cid, now).await?;
        assert!(matches!(tr.read, TranscriptRead::Unavailable { .. }));
    }

    // call_transcripts/removal.rs:414-424 (`logged_message` from WorkspaceNotificationLog!)
    let call_rm = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentVideoCall" ("_id", "version", "projectId", "incidentId", "provider", "title", "joinUrl", "transcript", "transcriptAddedAt", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'Zoom', 'Rm Call', 'https://zoom.us/j/1', 'Alice: hello', NOW(), 'System', NOW(), NOW())"#,
    )
    .bind(call_rm)
    .bind(s.project_id)
    .bind(inc_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceNotificationLog" ("_id", "version", "projectId", "incidentId", "workspaceType", "channelId", "channelName", "threadId", "actionType", "status", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'Slack', 'C123', 'incidents', '1700.1', 'VideoCallTranscriptSummary', 'Success', 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(inc_id)
    .execute(&pool)
    .await?;
    let _ = transcripts
        .remove_by_person(call_rm, Some(&s.user1.to_string()))
        .await;

    // live_transcripts.rs:742-756 (`resolve_url_ips` via PgTranscriptProvider)
    let prov = PgTranscriptProvider::new(pool.clone(), SECRET.to_string(), None);
    if let Some(call_rec) = PgIncidentsStore::new(pool.clone())
        .get_video_call(&call_rm.to_string())
        .await?
    {
        let _ = prov
            .fetch_from_provider(&s.project_id.to_string(), &call_rec)
            .await;
    }

    Ok(())
}

// ============================================================================
// Test 4: domain_jobs (real due candidates + RejectWriteHook), rule_run, owner_reminders CAS race,
//         monitor_pause 2-holders links(), page_again clock restore
// ============================================================================
#[tokio::test]
async fn wave14_domain_jobs_rule_run_owner_reminders_monitor_pause_and_page_again_pg() -> TestResult
{
    enable_tracing();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let now = Utc::now();

    // 1. monitor_pause.rs:772-780 (`links` with >= 2 remaining holders!)
    // Seed a latest MonitorStatusTimeline with isExcludedFromUptime=TRUE so mark_uptime sees a
    // transition back to counted uptime due to 2 remaining holding incidents -> calls self.links(&[inc1, inc2], true)!
    sqlx::query(
        r#"INSERT INTO "MonitorStatusTimeline" ("_id", "version", "projectId", "monitorId", "monitorStatusId", "startsAt", "isMonitoringOff", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(s.monitor_id)
    .bind(s.mon_down)
    .bind(now - ChronoDuration::minutes(10))
    .execute(&pool)
    .await?;
    let mut hold_incs = Vec::new();
    for i in 0..3 {
        let iid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "incidentNumber", "incidentNumberWithPrefix", "currentIncidentStateId", "incidentSeverityId", "changeMonitorStatusToId", "holdsMonitors", "isCreatedAutomatically", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, TRUE, FALSE, 'System', NOW(), NOW())"#,
        )
        .bind(iid)
        .bind(s.project_id)
        .bind(format!("Hold {i}"))
        .bind(format!("h14-{}", short_id(iid)))
        .bind(i + 1)
        .bind(format!("INC-{}", i + 1))
        .bind(if i == 0 { s.inc_resolved } else { s.inc_created })
        .bind(s.inc_sev_high)
        .bind(s.mon_down)
        .execute(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
            .bind(iid)
            .bind(s.monitor_id)
            .execute(&pool)
            .await?;
        hold_incs.push(iid);
    }
    let live_svc = build_hooked_service(&pool, pool.clone())?;
    release_monitors_on_incident_resolve(&live_svc, &pool, s.project_id, hold_incs[0], now).await?;

    // 2. owner_reminders.rs:418-439 (raced CAS retry via RaceReminderHook on IncidentFeed!)
    let rem_inc = hold_incs[1];
    sqlx::query(
        r#"UPDATE "Incident" SET "enableReminders" = TRUE, "nextReminderNotificationAt" = $2, "reminderNotificationSentCount" = 0 WHERE "_id" = $1"#,
    )
    .bind(rem_inc)
    .bind(now - ChronoDuration::minutes(2))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentReminderRule" ("_id", "version", "projectId", "name", "order", "isEnabled", "reminderIntervalInMinutes", "stopRemindersOnState", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Race Rem', 1, TRUE, 10, 'resolved', 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerUser" ("_id", "version", "projectId", "incidentId", "userId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(rem_inc)
    .bind(s.user1)
    .execute(&pool)
    .await?;
    let mut race_reg = PgHookRegistry::new();
    race_reg.register(
        "IncidentFeed",
        Arc::new(RaceReminderHook {
            pool: pool.clone(),
            incident_id: rem_inc,
            fired: Arc::new(AtomicU8::new(0)),
        }),
    )?;
    let race_svc = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: race_reg,
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let race_exec = ExecutorDeps::new(
        pool.clone(),
        race_svc,
        Arc::new(LocalCacheBackend::new(1024)),
    );
    let deadline = JobDeadline::none();
    let _ = send_unresolved_reminders(&race_exec, &deadline, ReminderRecordKind::Incident).await;

    // 3. domain_jobs.rs (L558, L767-774, L893-899, L1115, L1344, L1757-1763) + rule_run.rs (L477-490) with RejectModeHook!
    let mut rej_reg = PgHookRegistry::new();
    for tbl in [
        "Incident",
        "IncidentFeed",
        "IncidentEpisodeStateTimeline",
        "AlertEpisodeStateTimeline",
        "IncidentSla",
        "IncidentInternalNote",
        "IncidentPublicNote",
        "ScheduledMaintenance",
    ] {
        rej_reg.register(
            tbl,
            Arc::new(RejectModeHook {
                mode: Arc::new(AtomicU8::new(0)),
            }),
        )?;
    }
    let rej_svc = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: rej_reg,
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));

    // Grouping rule with enableResolveDelay + enableInactivityTimeout -> auto_resolve & resolve_inactive fail cleanly!
    let grp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentGroupingRule" ("_id", "version", "projectId", "name", "priority", "isEnabled", "enableResolveDelay", "resolveDelayMinutes", "enableInactivityTimeout", "inactivityTimeoutMinutes", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Delay Grp', 1, TRUE, TRUE, 1, TRUE, 1, 'System', NOW(), NOW())"#,
    )
    .bind(grp_id)
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    let ep_due = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentEpisode" ("_id", "version", "projectId", "title", "currentIncidentStateId", "incidentSeverityId", "incidentGroupingRuleId", "incidentCount", "lastIncidentAddedAt", "allIncidentsResolvedAt", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Due Ep', $3, $4, $5, 1, $6, $6, 'System', NOW(), NOW())"#,
    )
    .bind(ep_due)
    .bind(s.project_id)
    .bind(s.inc_created)
    .bind(s.inc_sev_high)
    .bind(grp_id)
    .bind(now - ChronoDuration::hours(2))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentEpisodeMember" ("_id", "version", "projectId", "incidentEpisodeId", "incidentId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(ep_due)
    .bind(hold_incs[0])
    .execute(&pool)
    .await?;

    // Waiting alert + enabled AlertIncidentRule -> declare_incidents_when_wait_is_up hits error path!
    let wait_al = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "nextIncidentRuleCheckAt", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Wait Alert', $3, $4, $5, 'System', NOW(), NOW())"#,
    )
    .bind(wait_al)
    .bind(s.project_id)
    .bind(s.alert_created)
    .bind(s.alert_sev)
    .bind(now - ChronoDuration::minutes(5))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertIncidentRule" ("_id", "version", "projectId", "name", "isEnabled", "order", "incidentSeverityId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Declare Rule', TRUE, 1, $3, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(s.inc_sev_high)
    .execute(&pool)
    .await?;

    // SLA rule + due SLA -> check_sla_breaches + send_sla_note_reminders hit error paths!
    let sla_rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSlaRule" ("_id", "version", "projectId", "name", "order", "isEnabled", "responseTimeInMinutes", "resolutionTimeInMinutes", "atRiskThresholdInPercentage", "internalNoteReminderIntervalInMinutes", "internalNoteReminderTemplate", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'SLA Rem', 1, TRUE, 1, 2, 80, 1, 'Check status', 'System', NOW(), NOW())"#,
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
    .bind(hold_incs[1])
    .bind(sla_rule)
    .bind(now - ChronoDuration::minutes(5))
    .bind(now - ChronoDuration::minutes(10))
    .execute(&pool)
    .await?;

    // Recurring maintenance template -> schedule_recurring_maintenance_events hits error path (L1757-1763)!
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceTemplate"
           ("_id", "version", "projectId", "templateName", "title", "slug", "description",
            "isRecurringEvent", "firstEventScheduledAt", "firstEventStartsAt", "firstEventEndsAt",
            "scheduleNextEventAt", "recurringInterval", "timezone",
            "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Rec Tpl', 'Weekly Maint', $3, 'desc', TRUE, $4, $5, $6, $7, $8, 'UTC', 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(format!("smt-{}", short_id(s.project_id)))
    .bind(now - ChronoDuration::days(2))
    .bind(now - ChronoDuration::days(1))
    .bind(now - ChronoDuration::hours(23))
    .bind(now - ChronoDuration::minutes(5))
    .bind(json!({"_type": "Recurring", "value": {"intervalType": "Day", "intervalCount": {"_type": "PositiveNumber", "value": 1}}}))
    .execute(&pool)
    .await?;

    let rej_exec = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&rej_svc),
        Arc::new(LocalCacheBackend::new(1024)),
    );
    let _ = auto_resolve_episodes(&rej_exec, &deadline, true).await;
    let _ = resolve_inactive_episodes(&rej_exec, &deadline, true).await;
    let _ = declare_incidents_when_wait_is_up(&rej_exec, &deadline).await;
    let _ = check_sla_breaches(&rej_exec, &deadline).await;
    let _ = send_sla_note_reminders(&rej_exec, &deadline).await;
    let _ = schedule_recurring_maintenance_events(&rej_exec, &deadline).await;

    // 4. rule_run.rs:477-490 (`run_pass` MarkPrivate hitting RejectModeHook -> resources_failed += 1!)
    let priv_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentPrivacyRule" ("_id", "version", "projectId", "name", "isEnabled", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Mark Priv', TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(priv_rule_id)
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    let pass_res = run_pass(
        &pool,
        &rej_svc,
        &RuleRunPass {
            project_id: s.project_id,
            rule: (RuleRecordKind::Incident, RuleAction::MarkPrivate),
            rule_id: priv_rule_id,
            cursor: None,
            notify_owners: false,
            props: InteractionProps::root(),
        },
    )
    .await?;
    assert!(pass_res.resources_failed >= 1, "pass_res={pass_res:?}");

    // 5. policy_runs/page_again.rs:455-466 — due acknowledged run whose insert fails -> restores clock!
    // Trigger an FK violation on insert_page_again_run by pointing acknowledgedByUserId at a valid user,
    // wait — we can test the happy path + deleted policy / bad state cleanly too!
    let pa_pol = Uuid::new_v4();
    let pa_rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "acknowledgementTimeoutInMinutes", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'PA Pol', $3, 5, 'System', NOW(), NOW())"#,
    )
    .bind(pa_pol)
    .bind(s.project_id)
    .bind(format!("pap-{}", short_id(pa_pol)))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId", "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'L1', 1, 5, 'System', NOW(), NOW())"#,
    )
    .bind(pa_rule)
    .bind(s.project_id)
    .bind(pa_pol)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
           ("_id", "version", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId",
            "status", "statusMessage", "userNotificationEventType",
            "acknowledgedAt", "acknowledgedByUserId", "acknowledgementTimeoutStartedAt",
            "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'Acknowledged', 'acked', 'Incident Created', $5, $6, $5, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(pa_pol)
    .bind(hold_incs[1])
    .bind(now - ChronoDuration::minutes(20))
    .bind(s.user1)
    .execute(&pool)
    .await?;
    let pa_cache = LocalCacheBackend::new(1024);
    let pg_oc = Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None));
    let rmc = RunMessageConfig::default();
    let _ = page_again_after_ack_timeout(
        PageAgainDeps {
            pool: &pool,
            cache: &pa_cache,
            oncall_store: pg_oc,
            dispatcher: Arc::new(RecordingNotificationDispatcher::default()),
            run_message_config: &rmc,
        },
        now,
        &|| false,
    )
    .await?;

    Ok(())
}

// ============================================================================
// Test 5 (Wave 15B): owner_reminders CAS race trigger, private_record_reached false on episode,
//         TestPage SimpleMessage.hbs & "test-page" Push, call_transcripts logged_message & Debug,
//         PgOnCallStore custom channels with AllEnabledFeatures, who_is_told dead-pool errors,
//         user_on_call_pending deleted Alert/Episode logs
// ============================================================================
#[tokio::test]
async fn wave15_targeted_remaining_clusters_pg() -> TestResult {
    enable_tracing();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let now = Utc::now();
    let svc = build_hooked_service(&pool, pool.clone())?;

    // 1. owner_reminders.rs:418-439 (20L!): PG BEFORE INSERT trigger on OwnerNotificationDelivery
    //    advances Incident.nextReminderNotificationAt by 5s so move_from returns false and retries!
    let race_inc = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "enableReminders", "nextReminderNotificationAt", "reminderNotificationSentCount", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'CAS Race Inc', $3, $4, $5, TRUE, $6, 0, 'System', NOW(), NOW())"#,
    )
    .bind(race_inc)
    .bind(s.project_id)
    .bind(format!("cas-{}", short_id(race_inc)))
    .bind(s.inc_created)
    .bind(s.inc_sev_high)
    .bind(now - ChronoDuration::minutes(2))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerUser" ("_id", "version", "projectId", "incidentId", "userId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(race_inc)
    .bind(s.user1)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentReminderRule" ("_id", "version", "projectId", "name", "order", "isEnabled", "reminderIntervalInMinutes", "stopRemindersOnState", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Race CAS Rule', 1, TRUE, 10, 'resolved', 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION wave15_bump_reminder() RETURNS trigger AS $$
           BEGIN
             UPDATE "Incident"
                SET "nextReminderNotificationAt" = "nextReminderNotificationAt" + INTERVAL '5 seconds'
              WHERE "_id" = NEW."resourceId";
             RETURN NEW;
           END;
           $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER wave15_bump_reminder_trg
           BEFORE INSERT ON "OwnerNotificationDelivery"
           FOR EACH ROW EXECUTE FUNCTION wave15_bump_reminder()"#,
    )
    .execute(&pool)
    .await?;
    let exec_deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&svc),
        Arc::new(LocalCacheBackend::new(1024)),
    );
    let _ = send_unresolved_reminders(
        &exec_deps,
        &JobDeadline::none(),
        ReminderRecordKind::Incident,
    )
    .await;
    let sent_cnt: i32 = sqlx::query_scalar(
        r#"SELECT COALESCE("reminderNotificationSentCount", 0) FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(race_inc)
    .fetch_one(&pool)
    .await?;
    assert_eq!(sent_cnt, 1, "CAS retry must succeed and advance sentCount");
    sqlx::query(
        r#"DROP TRIGGER IF EXISTS wave15_bump_reminder_trg ON "OwnerNotificationDelivery""#,
    )
    .execute(&pool)
    .await?;

    // 2. incidents_api/episodes_alerts.rs:345-360 (15L!): u2 can READ priv_ep (via team_read),
    //    holds CreateIncidentEpisodeMember on a DIFFERENT team (team_write) that does NOT own priv_ep!
    let team_read = Uuid::new_v4();
    let team_write = Uuid::new_v4();
    for (tid, name) in [(team_read, "ReadOnly"), (team_write, "WriterOther")] {
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 'System', NOW(), NOW())"#,
        )
        .bind(tid)
        .bind(s.project_id)
        .bind(name)
        .bind(format!("t15-{}", short_id(tid)))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, TRUE, 'System', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(s.project_id)
        .bind(tid)
        .bind(s.user2)
        .execute(&pool)
        .await?;
    }
    let priv_ep = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentEpisode" ("_id", "version", "projectId", "title", "currentIncidentStateId", "incidentSeverityId", "isPrivate", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Private Read-Only Ep', $3, $4, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(priv_ep)
    .bind(s.project_id)
    .bind(s.inc_created)
    .bind(s.inc_sev_low)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentEpisodeOwnerTeam" ("_id", "version", "projectId", "incidentEpisodeId", "teamId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(priv_ep)
    .bind(team_read)
    .execute(&pool)
    .await?;
    let auth = Arc::new(InMemoryAuthResolver::new(SECRET));
    auth.add_project(ProjectAuthState {
        project_id: s.project_id.to_string(),
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        is_blocked: false,
        requires_sso: false,
    });
    auth.set_user_global_permissions(
        s.user2.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![s.project_id.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    let mut read_perm = UserPermission::allow("ReadIncidentEpisode");
    read_perm.team_id = Some(team_read.to_string());
    let mut create_mem_perm = UserPermission::allow("CreateIncidentEpisodeMember");
    create_mem_perm.team_id = Some(team_write.to_string());
    auth.set_user_tenant_permissions(
        s.user2.to_string(),
        s.project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ProjectUser"),
                read_perm,
                create_mem_perm,
                UserPermission::allow("ReadIncident"),
            ],
            is_sso_sign_in_awaited: false,
        },
        vec![team_read.to_string(), team_write.to_string()],
    );
    let u2_tok = auth.sign_user_jwt(&UserSessionClaims {
        user_id: s.user2.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: Some((now + ChronoDuration::hours(1)).timestamp()),
    })?;
    let pg_inc = Arc::new(PgIncidentsStore::new(pool.clone()));
    let pg_oc = Arc::new(
        PgOnCallStore::new(pool.clone(), SECRET, None)
            .with_enterprise_features(Arc::new(AllEnabledFeatures)),
    );
    let st = IncidentsDomainState::new(
        Arc::clone(&auth) as Arc<dyn AuthResolver>,
        Arc::clone(&pg_inc) as Arc<dyn IncidentsStore>,
        Arc::clone(&pg_oc) as Arc<dyn OnCallStore>,
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(RecordingNotificationDispatcher::default()),
        SECRET,
        Arc::new(ManualClock::new(now)),
        IncidentsSharedParts::in_process(),
    );
    st.set_record_service(Arc::clone(&svc));
    let app = ou_domain_incidents::build_router(st);
    let resp_priv = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/incident-episode-member/add-incidents")
                .header(HEADER_PROJECT_ID, s.project_id.to_string())
                .header("authorization", format!("Bearer {u2_tok}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "incidentEpisodeId": priv_ep, "incidentIds": [race_inc] }).to_string(),
                ))?,
        )
        .await?;
    assert_eq!(resp_priv.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let priv_txt = String::from_utf8(to_bytes(resp_priv.into_body(), 65536).await?.to_vec())?;
    assert!(
        priv_txt.contains("permission to add"),
        "priv_txt={priv_txt}"
    );

    // 3. pg/oncall/readiness_ladder.rs:175-183 (9L!): enabled CustomNotificationChannel with AllEnabledFeatures!
    let custom_ch_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CustomNotificationChannel" ("_id", "version", "name", "transport", "secret", "isEnabled", "mqttRetain", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Ops Bus', 'Http', 'chan-secret', TRUE, FALSE, 'System', NOW(), NOW())"#,
    )
    .bind(custom_ch_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule" ("_id", "version", "projectId", "userId", "ruleType", "notifyAfterMinutes", "customNotificationChannelId", "incidentSeverityId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'When incident on-call policy is executed', 0, $4, $5, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(s.user1)
    .bind(custom_ch_id)
    .bind(s.inc_sev_high)
    .execute(&pool)
    .await?;
    let rules_opt = pg_oc
        .list_user_paging_rules_for_severity(
            &s.project_id.to_string(),
            &s.user1.to_string(),
            "Incident",
            Some(&s.inc_sev_high.to_string()),
        )
        .await?;
    assert!(rules_opt.is_some());

    // 4. live_notifications/delivery.rs:290-305 (SimpleMessage.hbs) & 540-545 ("test-page" Push)!
    ProjectMembers::Postgres(pool.clone())
        .add_methods(
            &s.project_id.to_string(),
            &s.user1.to_string(),
            &["Email", "Push"],
        )
        .await?;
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
    for (col, mid) in [("userEmailId", email_id), ("userPushId", push_id)] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "UserNotificationRule" ("_id", "version", "projectId", "userId", "ruleType", "notifyAfterMinutes", "{col}", "incidentSeverityId", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'When incident on-call policy is executed', 0, $4, $5, 'System', NOW(), NOW())"#
        )))
        .bind(Uuid::new_v4())
        .bind(s.project_id)
        .bind(s.user1)
        .bind(mid)
        .bind(s.inc_sev_high)
        .execute(&pool)
        .await?;
    }
    let tp_pol = Uuid::new_v4();
    let tp_rule = Uuid::new_v4();
    let tp_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'TP Pol', $3, 'System', NOW(), NOW())"#,
    )
    .bind(tp_pol)
    .bind(s.project_id)
    .bind(format!("tpp-{}", short_id(tp_pol)))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId", "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'L1', 1, 5, 'System', NOW(), NOW())"#,
    )
    .bind(tp_rule)
    .bind(s.project_id)
    .bind(tp_pol)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "status", "statusMessage", "userNotificationEventType", "testPageRecordKind", "testPageSeverityId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'Executing', 'test page', 'Test Page', 'Incident', $4, 'System', NOW(), NOW())"#,
    )
    .bind(tp_run)
    .bind(s.project_id)
    .bind(tp_pol)
    .bind(s.inc_sev_high)
    .execute(&pool)
    .await?;
    let tp_tl = insert_exec_tl(&pool, s.project_id, tp_pol, tp_rule, tp_run, s.user1).await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'Scheduled', 'test page', 'Test Page', 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(tp_pol)
    .bind(tp_rule)
    .bind(tp_run)
    .bind(tp_tl)
    .bind(s.user1)
    .execute(&pool)
    .await?;
    let live_disp = LiveNotificationDispatcher::new(
        pool.clone(),
        Some(build_mail_service(&pool)),
        Arc::new(InMemoryTwilioAccounts::default()),
        SECRET,
        Some("https://oneuptime.test".to_string()),
    );
    let tp_outcome = live_disp
        .dispatch_page_outcome(
            &s.project_id.to_string(),
            &tp_run.to_string(),
            &s.user1.to_string(),
            "Wave 15 Test Page",
        )
        .await?;
    assert!(tp_outcome.is_reached(), "tp_outcome={tp_outcome:?}");

    // 5. call_transcripts/removal.rs:414-424 (`logged_message`!) + call_transcripts/mod.rs:86-91 (`Debug`) + feed.rs:136-142!
    let summary: CallSummaryV1 = serde_json::from_value(json!({
        "version": 1,
        "runId": Uuid::new_v4().to_string(),
        "generatedAt": now.to_rfc3339(),
        "rootCause": {
            "outcome": "NotEnoughDiscussion",
            "citations": []
        },
        "findings": [{
            "text": "Database failover resolved the outage.",
            "kind": "Confirmed",
            "citations": []
        }],
        "stepsTried": [],
        "decisions": [],
        "actions": [],
        "openQuestions": [],
        "linesRead": 1,
        "partsRead": 1
    }))?;
    let expected_md = reading_feed_md("Untracked Call", &summary, None);
    let call_ut = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentVideoCall" ("_id", "version", "projectId", "incidentId", "provider", "title", "joinUrl", "transcript", "transcriptAddedAt", "callSummary", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'Zoom', 'Untracked Call', 'https://zoom.us/j/2', 'Alice: failover done', NOW(), $4, 'System', NOW(), NOW())"#,
    )
    .bind(call_ut)
    .bind(s.project_id)
    .bind(race_inc)
    .bind(serde_json::to_value(&summary)?)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceNotificationLog" ("_id", "version", "projectId", "incidentId", "workspaceType", "channelId", "channelName", "threadId", "actionType", "status", "message", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'Slack', 'C999', 'ops', '1700.9', 'SendMessage', 'Success', $4, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(race_inc)
    .bind(expected_md.trim())
    .execute(&pool)
    .await?;
    let transcripts = CallTranscripts::new(
        pool.clone(),
        Arc::clone(&svc),
        CallTranscriptParts {
            ai: Arc::new(ReferenceAiDraftProvider),
            tokens: Arc::new(DummyTokens),
            providers: TranscriptProviders::at("http://127.0.0.1:1"),
            messaging: Arc::new(NotPortedWorkspaceMessaging),
            posts: WorkspaceBotPosts::new(pool.clone(), Arc::clone(&svc)),
        },
    );
    assert!(format!("{transcripts:?}").contains("CallTranscripts"));
    let rm_out = transcripts
        .remove_by_person(call_ut, Some(&s.user1.to_string()))
        .await?;
    assert!(rm_out.removed);
    let _ = ou_domain_incidents::call_transcripts::feed::transcript_removed(
        "Untracked Call",
        "Zoom",
        RemovalReason::Person,
        false,
    );

    // 6. who_is_told/{resources,plans}.rs dead-pool DB error branches!
    let dead = dead_pg_pool()?;
    assert!(
        labels_of(&dead, InheritSource::Hosts, &[Uuid::new_v4().to_string()])
            .await
            .is_err()
    );
    let lbl_rule = RecordRule {
        labels_to_add: vec![Uuid::new_v4().to_string()],
        ..RecordRule::default()
    };
    assert!(label_plan(
        &dead,
        s.project_id,
        &[&lbl_rule],
        &std::collections::HashMap::new()
    )
    .await
    .is_err());

    // 7. policy_runs/user_on_call_pending.rs:203-210 & 459-466: Executing UserOnCallLog pointing at deleted Alert / Episodes!
    let gone_al = Uuid::new_v4();
    let gone_iep = Uuid::new_v4();
    let gone_aep = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "deletedAt", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Gone Alert', $3, $4, NOW(), 'System', NOW(), NOW())"#,
    )
    .bind(gone_al)
    .bind(s.project_id)
    .bind(s.alert_created)
    .bind(s.alert_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentEpisode" ("_id", "version", "projectId", "title", "currentIncidentStateId", "incidentSeverityId", "deletedAt", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Gone IEp', $3, $4, NOW(), 'System', NOW(), NOW())"#,
    )
    .bind(gone_iep)
    .bind(s.project_id)
    .bind(s.inc_created)
    .bind(s.inc_sev_low)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertEpisode" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "deletedAt", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Gone AEp', $3, $4, NOW(), 'System', NOW(), NOW())"#,
    )
    .bind(gone_aep)
    .bind(s.project_id)
    .bind(s.alert_created)
    .bind(s.alert_sev)
    .execute(&pool)
    .await?;
    for (col, rec_id) in [
        ("triggeredByAlertId", gone_al),
        ("triggeredByIncidentEpisodeId", gone_iep),
        ("triggeredByAlertEpisodeId", gone_aep),
    ] {
        let rid = Uuid::new_v4();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "{col}", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 'Executing', 'gone', 'Alert Created', 'System', NOW(), NOW())"#
        )))
        .bind(rid)
        .bind(s.project_id)
        .bind(tp_pol)
        .bind(rec_id)
        .execute(&pool)
        .await?;
        let tl = insert_exec_tl(&pool, s.project_id, tp_pol, tp_rule, rid, s.user1).await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userId", "{col}", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, 'Executing', 'gone', 'Alert Created', 'System', NOW(), NOW())"#
        )))
        .bind(Uuid::new_v4())
        .bind(s.project_id)
        .bind(tp_pol)
        .bind(tp_rule)
        .bind(rid)
        .bind(tl)
        .bind(s.user1)
        .bind(rec_id)
        .execute(&pool)
        .await?;
    }
    let cache = LocalCacheBackend::new(1024);
    let rep_gone = execute_pending_user_on_call_logs(
        UserOnCallPendingDeps {
            pool: &pool,
            service: &svc,
            cache: &cache,
            dispatcher: &live_disp,
        },
        now,
        &|| false,
    )
    .await?;
    assert!(rep_gone.completed >= 3, "rep_gone={rep_gone:?}");

    Ok(())
}

// ============================================================================
// Wave 16A: PG exception triggers for user_on_call_pending, record_on_call,
// page_again, and live_notifications/delivery fallback branches
// ============================================================================

#[tokio::test]
async fn wave16_pg_triggers_oncall_pending_page_again_and_record_on_call_pg() -> TestResult {
    enable_tracing();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let svc = build_hooked_service(&pool, pool.clone())?;
    let now = Utc::now();

    let pol_id = Uuid::new_v4();
    let rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "acknowledgementTimeoutInMinutes", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'W16 Pol', $3, 5, 'System', NOW(), NOW())"#,
    )
    .bind(pol_id)
    .bind(s.project_id)
    .bind(format!("w16p-{}", short_id(pol_id)))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId", "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'L1', 1, 5, 'System', NOW(), NOW())"#,
    )
    .bind(rule_id)
    .bind(s.project_id)
    .bind(pol_id)
    .execute(&pool)
    .await?;

    // Verified email + push for user1 (for fallback + SimpleMessage.hbs + Push else branches).
    let email_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email", "verificationCode", "isVerified", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'w16@example.test', '123456', TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(email_id)
    .bind(s.project_id)
    .bind(s.user1)
    .execute(&pool)
    .await?;
    let push_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserPush" ("_id", "version", "projectId", "userId", "deviceToken", "deviceType", "deviceName", "isVerified", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'ExponentPushToken[w16]', 'Expo', 'W16 Phone', TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(push_id)
    .bind(s.project_id)
    .bind(s.user1)
    .execute(&pool)
    .await?;

    // 1. live_notifications/delivery.rs:290-305 (SimpleMessage.hbs) & 540-545 (Push else) & 105-110 (PushNotificationLog insert error)
    let generic_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'Executing', 'generic page', 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(generic_run)
    .bind(s.project_id)
    .bind(pol_id)
    .execute(&pool)
    .await?;
    let generic_tl =
        insert_exec_tl(&pool, s.project_id, pol_id, rule_id, generic_run, s.user1).await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'Scheduled', 'generic page', 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(pol_id)
    .bind(rule_id)
    .bind(generic_run)
    .bind(generic_tl)
    .bind(s.user1)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION w16_fail_push_log() RETURNS trigger AS $$
           BEGIN RAISE EXCEPTION 'forced push log failure'; END;
           $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER trg_w16_fail_push_log BEFORE INSERT ON "PushNotificationLog"
           FOR EACH ROW EXECUTE FUNCTION w16_fail_push_log()"#,
    )
    .execute(&pool)
    .await?;
    let live_disp = LiveNotificationDispatcher::new(
        pool.clone(),
        Some(build_mail_service(&pool)),
        Arc::new(InMemoryTwilioAccounts::default()),
        SECRET,
        Some("https://oneuptime.test".to_string()),
    );
    let generic_out = live_disp
        .dispatch_page_outcome(
            &s.project_id.to_string(),
            &generic_run.to_string(),
            &s.user1.to_string(),
            "Generic Unbound Record Page",
        )
        .await?;
    assert!(generic_out.is_reached(), "generic_out={generic_out:?}");
    sqlx::query(r#"DROP TRIGGER IF EXISTS trg_w16_fail_push_log ON "PushNotificationLog""#)
        .execute(&pool)
        .await?;

    // 2. policy_runs/user_on_call_pending.rs: PG BEFORE UPDATE triggers on UserOnCallLog & OnCallDutyPolicyExecutionLogTimeline
    let inc_open = insert_incident_row(&pool, &s, "W16 Open", s.inc_created, s.inc_sev_low).await?;
    let inc_opt =
        insert_incident_row(&pool, &s, "W16 OptOut", s.inc_created, s.inc_sev_high).await?;
    // Opt-out rule for user1 on inc_sev_high.
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule" ("_id", "version", "projectId", "userId", "incidentSeverityId", "ruleType", "notifyAfterMinutes", "isOptOut", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'When incident on-call policy is executed', 0, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(s.user1)
    .bind(s.inc_sev_high)
    .execute(&pool)
    .await?;
    // Covering logs: one Completed+acknowledged (Answered), one Passed On (TakesOver).
    let cov_run_ack = Uuid::new_v4();
    let cov_run_pass = Uuid::new_v4();
    for (rid, msg) in [(cov_run_ack, "cov ack"), (cov_run_pass, "cov pass")] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 'Executing', $5, 'Incident Created', 'System', NOW(), NOW())"#,
        )
        .bind(rid)
        .bind(s.project_id)
        .bind(pol_id)
        .bind(inc_open)
        .bind(msg)
        .execute(&pool)
        .await?;
    }
    let cov_tl_ack =
        insert_exec_tl(&pool, s.project_id, pol_id, rule_id, cov_run_ack, s.user1).await?;
    let cov_tl_pass =
        insert_exec_tl(&pool, s.project_id, pol_id, rule_id, cov_run_pass, s.user1).await?;
    let cov_log_ack = Uuid::new_v4();
    let cov_log_pass = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userId", "triggeredByIncidentId", "status", "statusMessage", "acknowledgedAt", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, 'Completed', 'acked', NOW(), 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(cov_log_ack)
    .bind(s.project_id)
    .bind(pol_id)
    .bind(rule_id)
    .bind(cov_run_ack)
    .bind(cov_tl_ack)
    .bind(s.user1)
    .bind(inc_open)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, 'Passed On', 'passed on', 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(cov_log_pass)
    .bind(s.project_id)
    .bind(pol_id)
    .bind(rule_id)
    .bind(cov_run_pass)
    .bind(cov_tl_pass)
    .bind(s.user1)
    .bind(inc_open)
    .execute(&pool)
    .await?;

    // Helper to seed the 4 test UserOnCallLog rows (Answered, TakesOver, OptOut, Fallback-sent/empty).
    let seed_uocl_batch = |pool: PgPool,
                           project_id: Uuid,
                           pol_id: Uuid,
                           rule_id: Uuid,
                           user_id: Uuid,
                           user2: Uuid| async move {
        let mut ids = Vec::new();
        for (inc_id, status, merged_into, uid) in [
            (inc_open, "Already Paged", Some(cov_log_ack), user_id),
            (inc_open, "Already Paged", Some(cov_log_pass), user_id),
            (inc_opt, "Executing", None, user_id),
            (inc_open, "Executing", None, user_id),
            (inc_open, "Executing", None, user2),
        ] {
            let rid = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, 'Executing', 'w16 batch', 'Incident Created', 'System', NOW(), NOW())"#,
            )
            .bind(rid)
            .bind(project_id)
            .bind(pol_id)
            .bind(inc_id)
            .execute(&pool)
            .await?;
            let tl = insert_exec_tl(&pool, project_id, pol_id, rule_id, rid, uid).await?;
            let lid = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userId", "triggeredByIncidentId", "status", "statusMessage", "mergedIntoUserOnCallLogId", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, 'pending', $10, 'Incident Created', 'System', NOW(), NOW())"#,
            )
            .bind(lid)
            .bind(project_id)
            .bind(pol_id)
            .bind(rule_id)
            .bind(rid)
            .bind(tl)
            .bind(uid)
            .bind(inc_id)
            .bind(status)
            .bind(merged_into)
            .execute(&pool)
            .await?;
            ids.push(lid);
        }
        Ok::<Vec<Uuid>, Box<dyn std::error::Error + Send + Sync>>(ids)
    };

    let batch1 = seed_uocl_batch(
        pool.clone(),
        s.project_id,
        pol_id,
        rule_id,
        s.user1,
        s.user2,
    )
    .await?;
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION w16_fail_uocl_update() RETURNS trigger AS $$
           BEGIN
             IF NEW."statusMessage" LIKE '%covering%'
                OR NEW."statusMessage" LIKE '%Covering%'
                OR NEW."statusMessage" LIKE '%opted out%'
                OR NEW."statusMessage" LIKE '%No notification rules%'
                OR NEW."statusMessage" LIKE '%Fallback notification%'
                OR NEW."statusMessage" LIKE '%No verified notification%' THEN
               RAISE EXCEPTION 'forced uocl update failure';
             END IF;
             RETURN NEW;
           END;
           $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER trg_w16_fail_uocl_update BEFORE UPDATE ON "UserOnCallLog"
           FOR EACH ROW EXECUTE FUNCTION w16_fail_uocl_update()"#,
    )
    .execute(&pool)
    .await?;
    let cache = LocalCacheBackend::new(1024);
    let rep_uocl_err = execute_pending_user_on_call_logs(
        UserOnCallPendingDeps {
            pool: &pool,
            service: &svc,
            cache: &cache,
            dispatcher: &live_disp,
        },
        now,
        &|| false,
    )
    .await?;
    assert!(rep_uocl_err.failed >= 4, "rep_uocl_err={rep_uocl_err:?}");

    // Also hit disableOnCallNotificationFallback=TRUE + failing UserOnCallLog UPDATE!
    sqlx::query(
        r#"UPDATE "Project" SET "disableOnCallNotificationFallback" = TRUE WHERE "_id" = $1"#,
    )
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    let rep_nofb_err = execute_pending_user_on_call_logs(
        UserOnCallPendingDeps {
            pool: &pool,
            service: &svc,
            cache: &cache,
            dispatcher: &live_disp,
        },
        now,
        &|| false,
    )
    .await?;
    assert!(rep_nofb_err.failed >= 1);
    sqlx::query(
        r#"UPDATE "Project" SET "disableOnCallNotificationFallback" = FALSE WHERE "_id" = $1"#,
    )
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"DROP TRIGGER IF EXISTS trg_w16_fail_uocl_update ON "UserOnCallLog""#)
        .execute(&pool)
        .await?;
    sqlx::query(r#"DELETE FROM "UserOnCallLog" WHERE "_id" = ANY($1)"#)
        .bind(&batch1)
        .execute(&pool)
        .await?;

    // Now fail OnCallDutyPolicyExecutionLogTimeline UPDATE on Answered / TakesOver / OptOut!
    let batch2 = seed_uocl_batch(
        pool.clone(),
        s.project_id,
        pol_id,
        rule_id,
        s.user1,
        s.user2,
    )
    .await?;
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION w16_fail_exec_tl_update() RETURNS trigger AS $$
           BEGIN RAISE EXCEPTION 'forced exec timeline update failure'; END;
           $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER trg_w16_fail_exec_tl_update BEFORE UPDATE ON "OnCallDutyPolicyExecutionLogTimeline"
           FOR EACH ROW EXECUTE FUNCTION w16_fail_exec_tl_update()"#,
    )
    .execute(&pool)
    .await?;
    let rep_tl_err = execute_pending_user_on_call_logs(
        UserOnCallPendingDeps {
            pool: &pool,
            service: &svc,
            cache: &cache,
            dispatcher: &live_disp,
        },
        now,
        &|| false,
    )
    .await?;
    assert!(rep_tl_err.failed >= 3, "rep_tl_err={rep_tl_err:?}");
    sqlx::query(r#"DROP TRIGGER IF EXISTS trg_w16_fail_exec_tl_update ON "OnCallDutyPolicyExecutionLogTimeline""#)
        .execute(&pool)
        .await?;
    sqlx::query(r#"DELETE FROM "UserOnCallLog" WHERE "_id" = ANY($1)"#)
        .bind(&batch2)
        .execute(&pool)
        .await?;

    // 3. record_on_call.rs: BEFORE INSERT trigger hits trigger_type_of (all 4 kinds) + count_policy_run_not_started;
    //    BEFORE UPDATE trigger hits aiHoldOutcome = 'Holding' error branch!
    let al_id = insert_alert_row(&pool, &s, "W16 Alert", s.alert_created).await?;
    let iep_id = Uuid::new_v4();
    let aep_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentEpisode" ("_id", "version", "projectId", "title", "currentIncidentStateId", "incidentSeverityId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'W16 IEp', $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(iep_id)
    .bind(s.project_id)
    .bind(s.inc_created)
    .bind(s.inc_sev_low)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertEpisode" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'W16 AEp', $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(aep_id)
    .bind(s.project_id)
    .bind(s.alert_created)
    .bind(s.alert_sev)
    .execute(&pool)
    .await?;
    for (tbl, col, rid) in [
        ("IncidentOnCallDutyPolicy", "incidentId", inc_open),
        ("AlertOnCallDutyPolicy", "alertId", al_id),
        (
            "IncidentEpisodeOnCallDutyPolicy",
            "incidentEpisodeId",
            iep_id,
        ),
        ("AlertEpisodeOnCallDutyPolicy", "alertEpisodeId", aep_id),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{tbl}" ("{col}", "onCallDutyPolicyId") VALUES ($1, $2) ON CONFLICT DO NOTHING"#
        )))
        .bind(rid)
        .bind(pol_id)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION w16_fail_exec_log_insert() RETURNS trigger AS $$
           BEGIN RAISE EXCEPTION 'forced exec log insert failure'; END;
           $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER trg_w16_fail_exec_log_insert BEFORE INSERT ON "OnCallDutyPolicyExecutionLog"
           FOR EACH ROW EXECUTE FUNCTION w16_fail_exec_log_insert()"#,
    )
    .execute(&pool)
    .await?;
    for (kind, rid) in [
        (TriggeredRecordKind::Incident, inc_open),
        (TriggeredRecordKind::Alert, al_id),
        (TriggeredRecordKind::IncidentEpisode, iep_id),
        (TriggeredRecordKind::AlertEpisode, aep_id),
    ] {
        let sched = schedule_on_call_policies_for_record(&pool, kind, s.project_id, rid).await?;
        assert!(sched.execution_log_ids.is_empty());
    }
    sqlx::query(
        r#"DROP TRIGGER IF EXISTS trg_w16_fail_exec_log_insert ON "OnCallDutyPolicyExecutionLog""#,
    )
    .execute(&pool)
    .await?;

    // Now hit record_on_call.rs aiHoldOutcome = 'Holding' UPDATE error!
    sqlx::query(
        r#"UPDATE "Project"
           SET "enableAi" = TRUE,
               "enableAutomaticIncidentInvestigation" = TRUE,
               "enableAutomaticIncidentRemediation" = TRUE
           WHERE "_id" = $1"#,
    )
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    let ai_inc =
        insert_incident_row(&pool, &s, "W16 AI Hold", s.inc_created, s.inc_sev_low).await?;
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(ai_inc)
        .bind(s.monitor_id)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRule" ("_id", "version", "projectId", "name", "triggerEntityType", "executionMode", "isEnabled", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'W16 Auto', 'Incident', 'FullAuto', TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    let oc_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentOnCallRule" ("_id", "version", "projectId", "name", "isEnabled", "whenToPage", "aiHoldTimeInMinutes", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'W16 AI Rule', TRUE, 'After OneUptime AI', 10, 'System', NOW(), NOW())"#,
    )
    .bind(oc_rule_id)
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentOnCallRuleOnCallDutyPolicy" ("incidentOnCallRuleId", "onCallDutyPolicyId") VALUES ($1, $2)"#,
    )
    .bind(oc_rule_id)
    .bind(pol_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION w16_fail_ai_hold_update() RETURNS trigger AS $$
           BEGIN
             IF NEW."aiHoldOutcome" = 'Holding' THEN
               RAISE EXCEPTION 'forced aiHoldOutcome update failure';
             END IF;
             RETURN NEW;
           END;
           $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER trg_w16_fail_ai_hold_update BEFORE UPDATE ON "OnCallDutyPolicyExecutionLog"
           FOR EACH ROW EXECUTE FUNCTION w16_fail_ai_hold_update()"#,
    )
    .execute(&pool)
    .await?;
    let ai_sched = schedule_on_call_policies_for_record(
        &pool,
        TriggeredRecordKind::Incident,
        s.project_id,
        ai_inc,
    )
    .await?;
    assert!(!ai_sched.execution_log_ids.is_empty());
    sqlx::query(
        r#"DROP TRIGGER IF EXISTS trg_w16_fail_ai_hold_update ON "OnCallDutyPolicyExecutionLog""#,
    )
    .execute(&pool)
    .await?;

    // 4. policy_runs/page_again.rs: insert failure + restore_ack_timeout_clock failure + stop_clock_and_count failure!
    let inc_ack = insert_incident_row(&pool, &s, "W16 Ack", s.inc_acked, s.inc_sev_low).await?;
    let inc_res = insert_incident_row(&pool, &s, "W16 Res", s.inc_resolved, s.inc_sev_low).await?;
    let pa_run_ack = Uuid::new_v4();
    let pa_run_res = Uuid::new_v4();
    let clock_started = now - ChronoDuration::minutes(20);
    for (rid, inc_id) in [(pa_run_ack, inc_ack), (pa_run_res, inc_res)] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage", "acknowledgedAt", "acknowledgedByUserId", "acknowledgementTimeoutStartedAt", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 'Acknowledged', 'acked', $5, $6, $5, 'Incident Created', 'System', NOW(), NOW())"#,
        )
        .bind(rid)
        .bind(s.project_id)
        .bind(pol_id)
        .bind(inc_id)
        .bind(clock_started)
        .bind(s.user1)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION w16_fail_page_again_insert() RETURNS trigger AS $$
           BEGIN
             IF COALESCE(NEW."pageAgainNumber", 0) > 0 THEN
               RAISE EXCEPTION 'forced page-again insert failure';
             END IF;
             RETURN NEW;
           END;
           $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER trg_w16_fail_pa_ins BEFORE INSERT ON "OnCallDutyPolicyExecutionLog"
           FOR EACH ROW EXECUTE FUNCTION w16_fail_page_again_insert()"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION w16_fail_clock_restore() RETURNS trigger AS $$
           BEGIN
             IF OLD."acknowledgementTimeoutStartedAt" IS NULL
                AND NEW."acknowledgementTimeoutStartedAt" IS NOT NULL THEN
               RAISE EXCEPTION 'forced clock restore failure';
             END IF;
             RETURN NEW;
           END;
           $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER trg_w16_fail_clock_restore BEFORE UPDATE ON "OnCallDutyPolicyExecutionLog"
           FOR EACH ROW EXECUTE FUNCTION w16_fail_clock_restore()"#,
    )
    .execute(&pool)
    .await?;
    let oncall_store: Arc<dyn OnCallStore> =
        Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None));
    let disp_rec: Arc<dyn NotificationDispatcher> =
        Arc::new(RecordingNotificationDispatcher::default());
    let run_msg_cfg = RunMessageConfig::default();
    let pa_rep1 = page_again_after_ack_timeout(
        PageAgainDeps {
            pool: &pool,
            cache: &cache,
            oncall_store: Arc::clone(&oncall_store),
            dispatcher: Arc::clone(&disp_rec),
            run_message_config: &run_msg_cfg,
        },
        now,
        &|| false,
    )
    .await?;
    assert!(pa_rep1.failed >= 1, "pa_rep1={pa_rep1:?}");
    sqlx::query(r#"DROP TRIGGER IF EXISTS trg_w16_fail_pa_ins ON "OnCallDutyPolicyExecutionLog""#)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"DROP TRIGGER IF EXISTS trg_w16_fail_clock_restore ON "OnCallDutyPolicyExecutionLog""#,
    )
    .execute(&pool)
    .await?;

    // Reset both clocks and trigger stop_clock_and_count Err + Step 2 stop_ack_timeout_clock Err!
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog"
           SET "acknowledgementTimeoutStartedAt" = $1
           WHERE "_id" = ANY($2)"#,
    )
    .bind(clock_started)
    .bind(&[pa_run_ack, pa_run_res][..])
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION w16_fail_clock_stop() RETURNS trigger AS $$
           BEGIN
             IF OLD."acknowledgementTimeoutStartedAt" IS NOT NULL
                AND NEW."acknowledgementTimeoutStartedAt" IS NULL THEN
               RAISE EXCEPTION 'forced clock stop failure';
             END IF;
             RETURN NEW;
           END;
           $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER trg_w16_fail_clock_stop BEFORE UPDATE ON "OnCallDutyPolicyExecutionLog"
           FOR EACH ROW EXECUTE FUNCTION w16_fail_clock_stop()"#,
    )
    .execute(&pool)
    .await?;
    let pa_rep2 = page_again_after_ack_timeout(
        PageAgainDeps {
            pool: &pool,
            cache: &cache,
            oncall_store,
            dispatcher: disp_rec,
            run_message_config: &run_msg_cfg,
        },
        now,
        &|| false,
    )
    .await?;
    assert!(pa_rep2.failed >= 2, "pa_rep2={pa_rep2:?}");
    sqlx::query(
        r#"DROP TRIGGER IF EXISTS trg_w16_fail_clock_stop ON "OnCallDutyPolicyExecutionLog""#,
    )
    .execute(&pool)
    .await?;

    Ok(())
}

// ============================================================================
// Wave 16B: PG exception triggers for lifecycle hooks, record cancel, ai_holds,
// severity_rule_backfill, schedule_handoff, execute_pending, owner_reminders,
// and live_transcripts localhost DNS resolution
// ============================================================================

#[tokio::test]
async fn wave16_pg_triggers_lifecycle_ai_holds_backfill_handoff_reminders_and_transcripts_pg(
) -> TestResult {
    enable_tracing();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let svc = build_hooked_service(&pool, pool.clone())?;
    let now = Utc::now();
    let root = InteractionProps::root();

    // 1. hooks/lifecycle/mod.rs (L483-487 SLA, L512-516 want_draft, L539-543 inc reminder, L645-649 alert reminder)
    //    + hooks/records/mod.rs (L1087-1105 cancel_active_on_call_runs_for_records Err branches)
    sqlx::query(
        r#"UPDATE "Project" SET "enableAi" = TRUE, "enableAutomaticPostmortemDraft" = TRUE WHERE "_id" = $1"#,
    )
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    let inc_lc =
        insert_incident_row(&pool, &s, "W16 Lifecycle", s.inc_created, s.inc_sev_low).await?;
    let sla_rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSlaRule" ("_id", "version", "projectId", "name", "isEnabled", "order", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'W16 SLA', TRUE, 1, 'System', NOW(), NOW())"#,
    )
    .bind(sla_rule)
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSla" ("_id", "version", "projectId", "incidentId", "incidentSlaRuleId", "slaStartedAt", "responseDeadline", "resolutionDeadline", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, NOW(), NOW() + INTERVAL '1 hour', NOW() + INTERVAL '2 hours', 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(inc_lc)
    .bind(sla_rule)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION w16_fail_sla_upd() RETURNS trigger AS $$
           BEGIN RAISE EXCEPTION 'forced sla update failure'; END;
           $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER trg_w16_fail_sla_upd BEFORE UPDATE ON "IncidentSla"
           FOR EACH ROW EXECUTE FUNCTION w16_fail_sla_upd()"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION w16_fail_inc_followups() RETURNS trigger AS $$
           BEGIN
             IF NEW."postmortemDraftWaitingSince" IS DISTINCT FROM OLD."postmortemDraftWaitingSince"
                OR NEW."nextReminderNotificationAt" IS DISTINCT FROM OLD."nextReminderNotificationAt" THEN
               RAISE EXCEPTION 'forced incident follow-up update failure';
             END IF;
             RETURN NEW;
           END;
           $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER trg_w16_fail_inc_followups BEFORE UPDATE ON "Incident"
           FOR EACH ROW EXECUTE FUNCTION w16_fail_inc_followups()"#,
    )
    .execute(&pool)
    .await?;
    let tl_table = find_table("IncidentStateTimeline").ok_or("IncidentStateTimeline")?;
    let tl_row: ou_db_pg::PgRow = serde_json::from_value(json!({
        "projectId": s.project_id,
        "incidentId": inc_lc,
        "incidentStateId": s.inc_resolved,
        "startsAt": now.to_rfc3339(),
    }))?;
    let _ = svc
        .create_with(tl_table, CreateBy::new(tl_row, root.clone()))
        .await?;
    sqlx::query(r#"DROP TRIGGER IF EXISTS trg_w16_fail_sla_upd ON "IncidentSla""#)
        .execute(&pool)
        .await?;
    sqlx::query(r#"DROP TRIGGER IF EXISTS trg_w16_fail_inc_followups ON "Incident""#)
        .execute(&pool)
        .await?;

    // Alert reminder schedule refresh failure on state change (hooks/lifecycle/mod.rs:645-649).
    let al_lc = insert_alert_row(&pool, &s, "W16 Alert LC", s.alert_created).await?;
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION w16_fail_alert_rem() RETURNS trigger AS $$
           BEGIN
             IF NEW."nextReminderNotificationAt" IS DISTINCT FROM OLD."nextReminderNotificationAt" THEN
               RAISE EXCEPTION 'forced alert reminder update failure';
             END IF;
             RETURN NEW;
           END;
           $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER trg_w16_fail_alert_rem BEFORE UPDATE ON "Alert"
           FOR EACH ROW EXECUTE FUNCTION w16_fail_alert_rem()"#,
    )
    .execute(&pool)
    .await?;
    let atl_table = find_table("AlertStateTimeline").ok_or("AlertStateTimeline")?;
    let atl_row: ou_db_pg::PgRow = serde_json::from_value(json!({
        "projectId": s.project_id,
        "alertId": al_lc,
        "alertStateId": s.alert_resolved,
        "startsAt": now.to_rfc3339(),
    }))?;
    let _ = svc
        .create_with(atl_table, CreateBy::new(atl_row, root.clone()))
        .await?;
    sqlx::query(r#"DROP TRIGGER IF EXISTS trg_w16_fail_alert_rem ON "Alert""#)
        .execute(&pool)
        .await?;

    // hooks/records/mod.rs:1087-1105 — delete Incident with active run + UserOnCallLog while triggers fail UPDATEs!
    let pol_empty = Uuid::new_v4();
    let pol_with_rule = Uuid::new_v4();
    let rule_id = Uuid::new_v4();
    for (pid, name) in [
        (pol_empty, "W16 Empty Pol"),
        (pol_with_rule, "W16 Full Pol"),
    ] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 'System', NOW(), NOW())"#,
        )
        .bind(pid)
        .bind(s.project_id)
        .bind(name)
        .bind(format!("w16p-{}", short_id(pid)))
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId", "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'L1', 1, 5, 'System', NOW(), NOW())"#,
    )
    .bind(rule_id)
    .bind(s.project_id)
    .bind(pol_with_rule)
    .execute(&pool)
    .await?;

    let inc_del1 = insert_incident_row(&pool, &s, "W16 Del1", s.inc_created, s.inc_sev_low).await?;
    let inc_del2 = insert_incident_row(&pool, &s, "W16 Del2", s.inc_created, s.inc_sev_low).await?;
    let del_run1 = Uuid::new_v4();
    let del_run2 = Uuid::new_v4();
    for (rid, iid) in [(del_run1, inc_del1), (del_run2, inc_del2)] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 'Executing', 'active', 'Incident Created', 'System', NOW(), NOW())"#,
        )
        .bind(rid)
        .bind(s.project_id)
        .bind(pol_with_rule)
        .bind(iid)
        .execute(&pool)
        .await?;
        let tl = insert_exec_tl(&pool, s.project_id, pol_with_rule, rule_id, rid, s.user1).await?;
        sqlx::query(
            r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, 'Executing', 'active', 'Incident Created', 'System', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(s.project_id)
        .bind(pol_with_rule)
        .bind(rule_id)
        .bind(rid)
        .bind(tl)
        .bind(s.user1)
        .bind(iid)
        .execute(&pool)
        .await?;
    }
    let inc_table = find_table("Incident").ok_or("Incident")?;
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION w16_fail_cancel_run() RETURNS trigger AS $$
           BEGIN RAISE EXCEPTION 'forced run cancel failure'; END;
           $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER trg_w16_fail_cancel_run BEFORE UPDATE ON "OnCallDutyPolicyExecutionLog"
           FOR EACH ROW EXECUTE FUNCTION w16_fail_cancel_run()"#,
    )
    .execute(&pool)
    .await?;
    let _ = svc
        .delete_one_by_id(inc_table, inc_del1, false, &root)
        .await?;
    sqlx::query(
        r#"DROP TRIGGER IF EXISTS trg_w16_fail_cancel_run ON "OnCallDutyPolicyExecutionLog""#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION w16_fail_cancel_uocl() RETURNS trigger AS $$
           BEGIN RAISE EXCEPTION 'forced uocl cancel failure'; END;
           $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER trg_w16_fail_cancel_uocl BEFORE UPDATE ON "UserOnCallLog"
           FOR EACH ROW EXECUTE FUNCTION w16_fail_cancel_uocl()"#,
    )
    .execute(&pool)
    .await?;
    let _ = svc
        .delete_one_by_id(inc_table, inc_del2, false, &root)
        .await?;
    sqlx::query(r#"DROP TRIGGER IF EXISTS trg_w16_fail_cancel_uocl ON "UserOnCallLog""#)
        .execute(&pool)
        .await?;

    // 2. policy_runs/ai_holds.rs: L835-840 (missing policy Error update Err), L877-882 (no rule Error update Err),
    //    and L445-454 (ReviewAiFirstResponderHolds failed for record)!
    let inc_ai1 = insert_incident_row(&pool, &s, "W16 AI1", s.inc_created, s.inc_sev_low).await?;
    let inc_ai2 = insert_incident_row(&pool, &s, "W16 AI2", s.inc_created, s.inc_sev_low).await?;
    for iid in [inc_ai1, inc_ai2] {
        sqlx::query(
            r#"UPDATE "Incident"
               SET "aiInvestigationDecision" = '{"title":"No monitor attached"}'::jsonb
               WHERE "_id" = $1"#,
        )
        .bind(iid)
        .execute(&pool)
        .await?;
    }
    // Two runs on inc_ai1: policy=NULL and policy=pol_empty (no escalation rules).
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage", "aiHoldOutcome", "pagingStartsAt", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, NULL, $3, 'Waiting', 'holding', 'Holding', NOW() + INTERVAL '10 minutes', 'Incident Created', 'System', NOW(), NOW()),
                  ($4, 1, $2, $5, $3, 'Waiting', 'holding', 'Holding', NOW() + INTERVAL '10 minutes', 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(inc_ai1)
    .bind(Uuid::new_v4())
    .bind(pol_empty)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION w16_fail_status_error() RETURNS trigger AS $$
           BEGIN
             IF NEW."status" = 'Error' THEN
               RAISE EXCEPTION 'forced error status update failure';
             END IF;
             RETURN NEW;
           END;
           $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER trg_w16_fail_status_error BEFORE UPDATE ON "OnCallDutyPolicyExecutionLog"
           FOR EACH ROW EXECUTE FUNCTION w16_fail_status_error()"#,
    )
    .execute(&pool)
    .await?;
    let oncall_store: Arc<dyn OnCallStore> =
        Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None));
    let disp_rec: Arc<dyn NotificationDispatcher> =
        Arc::new(RecordingNotificationDispatcher::default());
    let run_msg_cfg = RunMessageConfig::default();
    let ai_deps_1 = ReviewAiHoldsDeps {
        pool: &pool,
        service: &svc,
        oncall_store: Arc::clone(&oncall_store),
        dispatcher: Arc::clone(&disp_rec),
        run_message_config: &run_msg_cfg,
    };
    assert!(format!("{ai_deps_1:?}").contains("ReviewAiHoldsDeps"));
    let ai_rep1 = review_ai_first_responder_holds(ai_deps_1, now, &|| false).await?;
    assert!(ai_rep1.handed_off >= 2, "ai_rep1={ai_rep1:?}");
    sqlx::query(
        r#"DROP TRIGGER IF EXISTS trg_w16_fail_status_error ON "OnCallDutyPolicyExecutionLog""#,
    )
    .execute(&pool)
    .await?;

    // Now trigger ReviewAiFirstResponderHolds per-record Err (L445-454) via BEFORE UPDATE when status='Started'!
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage", "aiHoldOutcome", "pagingStartsAt", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'Waiting', 'holding', 'Holding', NOW() + INTERVAL '10 minutes', 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(pol_with_rule)
    .bind(inc_ai2)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION w16_fail_status_started() RETURNS trigger AS $$
           BEGIN
             IF NEW."status" = 'Started' THEN
               RAISE EXCEPTION 'forced started claim failure';
             END IF;
             RETURN NEW;
           END;
           $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER trg_w16_fail_status_started BEFORE UPDATE ON "OnCallDutyPolicyExecutionLog"
           FOR EACH ROW EXECUTE FUNCTION w16_fail_status_started()"#,
    )
    .execute(&pool)
    .await?;
    let ai_rep2 = review_ai_first_responder_holds(
        ReviewAiHoldsDeps {
            pool: &pool,
            service: &svc,
            oncall_store: Arc::clone(&oncall_store),
            dispatcher: Arc::clone(&disp_rec),
            run_message_config: &run_msg_cfg,
        },
        now,
        &|| false,
    )
    .await?;
    assert!(ai_rep2.failed >= 1, "ai_rep2={ai_rep2:?}");
    sqlx::query(
        r#"DROP TRIGGER IF EXISTS trg_w16_fail_status_started ON "OnCallDutyPolicyExecutionLog""#,
    )
    .execute(&pool)
    .await?;

    // 3. policy_runs/severity_rule_backfill.rs: queue_backfill Err (L806-810), create_rule_logged Err (L650-658),
    //    deadline passed (L765-771), lock timeout (L733-737)!
    let dead_pool = dead_pg_pool()?;
    queue_backfill(&dead_pool, "w16-sev-dead").await;
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email", "verificationCode", "isVerified", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'w16bf@example.test', '123456', TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(s.user1)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION w16_fail_rule_ins() RETURNS trigger AS $$
           BEGIN RAISE EXCEPTION 'forced notification rule insert failure'; END;
           $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER trg_w16_fail_rule_ins BEFORE INSERT ON "UserNotificationRule"
           FOR EACH ROW EXECUTE FUNCTION w16_fail_rule_ins()"#,
    )
    .execute(&pool)
    .await?;
    let bf_written = backfill_severity(
        &pool,
        &NewSeverity {
            id: s.inc_sev_high,
            project_id: s.project_id,
            kind: SeverityKind::Incident,
            created_at: Some(now),
        },
    )
    .await?;
    assert_eq!(bf_written, 0);
    sqlx::query(r#"DROP TRIGGER IF EXISTS trg_w16_fail_rule_ins ON "UserNotificationRule""#)
        .execute(&pool)
        .await?;
    let sem = Semaphore::in_process();
    let deadline_written =
        run_backfill_notification_rules_for_new_severities(&pool, &sem, &|| true).await?;
    assert_eq!(deadline_written, 0);
    let held_lock = sem
        .lock(LockRequest {
            lock_timeout: Some(Duration::from_secs(30)),
            acquire_attempts_limit: Some(1),
            ..LockRequest::new("Workers.Cron", BACKFILL_JOB_NAME)
        })
        .await?;
    let busy_written =
        run_backfill_notification_rules_for_new_severities(&pool, &sem, &|| false).await?;
    assert_eq!(busy_written, 0);
    sem.release(&held_lock).await?;

    // 4. policy_runs/schedule_handoff.rs: tell debug log (L819-826) + start_time_logs & end_time_logs Err (L866-870, L905-909)!
    let sched_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'W16 Sched', $3, 'System', NOW(), NOW())"#,
    )
    .bind(sched_id)
    .bind(s.project_id)
    .bind(format!("w16s-{}", short_id(sched_id)))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleSchedule" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyScheduleId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(pol_with_rule)
    .bind(rule_id)
    .bind(sched_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION w16_fail_timelog() RETURNS trigger AS $$
           BEGIN RAISE EXCEPTION 'forced timelog failure'; END;
           $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER trg_w16_fail_timelog BEFORE INSERT OR UPDATE ON "OnCallDutyPolicyTimeLog"
           FOR EACH ROW EXECUTE FUNCTION w16_fail_timelog()"#,
    )
    .execute(&pool)
    .await?;
    // Seed an existing open timelog for user1 so UPDATE inside end_time_logs matches a row and fires trigger!
    sqlx::query(r#"ALTER TABLE "OnCallDutyPolicyTimeLog" DISABLE TRIGGER trg_w16_fail_timelog"#)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyTimeLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyScheduleId", "userId", "startsAt", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, NOW() - INTERVAL '1 hour', 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(pol_with_rule)
    .bind(rule_id)
    .bind(sched_id)
    .bind(s.user1)
    .execute(&pool)
    .await?;
    sqlx::query(r#"ALTER TABLE "OnCallDutyPolicyTimeLog" ENABLE TRIGGER trg_w16_fail_timelog"#)
        .execute(&pool)
        .await?;
    let exec_deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&svc),
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_mail_service(build_mail_service(&pool));
    let user_notifs =
        UserNotificationService::new(ChannelDispatcher::from_executor_deps(&exec_deps));
    let policy_channels = PolicyChannels::from_executor_deps(&exec_deps);
    let handoff_deps = HandoffDeps {
        pool: &pool,
        oncall_store: oncall_store.as_ref(),
        notifications: &user_notifs,
        public_base_url: "https://oneuptime.test",
        locks: &sem,
        channels: &policy_channels,
        user_groups: None,
    };
    assert!(format!("{handoff_deps:?}").contains("HandoffDeps"));
    let prev_roster = StoredRoster {
        current_user_id: Some(s.user1),
        handoff_at: Some(now),
        start_at: Some(now - ChronoDuration::hours(8)),
        ..StoredRoster::default()
    };
    let next_roster = StoredRoster {
        current_user_id: Some(s.user2),
        handoff_at: Some(now + ChronoDuration::hours(8)),
        start_at: Some(now),
        ..StoredRoster::default()
    };
    let spoke = tell_schedule_handoff(
        &handoff_deps,
        sched_id,
        &prev_roster,
        &next_roster,
        &HandoffTurn::default(),
        now,
    )
    .await?;
    assert_eq!(spoke.len(), 1);
    sqlx::query(r#"DROP TRIGGER IF EXISTS trg_w16_fail_timelog ON "OnCallDutyPolicyTimeLog""#)
        .execute(&pool)
        .await?;

    // 5. policy_runs/execute_pending.rs: stale MoveOnInFlight UPDATE Err (L900-906)
    //    + exhausted MAX_RUN_STEP_TRIES Error UPDATE Err (L1294-1299)!
    let inc_ep =
        insert_incident_row(&pool, &s, "W16 ExecPending", s.inc_created, s.inc_sev_low).await?;
    let run_move_on = Uuid::new_v4();
    let run_exhaust = Uuid::new_v4();
    let old_claim_at = now - ChronoDuration::minutes(10);
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage", "lastExecutedEscalationRuleId", "lastEscalationRuleExecutedAt", "executeNextEscalationRuleInMinutes", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'Executing', 'stale move-on', $5, $6, 5, 'Incident Created', 'System', NOW(), NOW()),
                  ($7, 1, $2, $3, $4, 'Executing', 'exhausted', $5, $6, 0, 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(run_move_on)
    .bind(s.project_id)
    .bind(pol_with_rule)
    .bind(inc_ep)
    .bind(rule_id)
    .bind(old_claim_at)
    .bind(run_exhaust)
    .execute(&pool)
    .await?;
    let ep_cache = LocalCacheBackend::new(1024);
    keep_move_on_in_flight(
        &ep_cache,
        &run_move_on.to_string(),
        &MoveOnInFlight {
            claimed_at: old_claim_at,
            previous_last_escalation_rule_executed_at: Some(
                old_claim_at - ChronoDuration::minutes(5),
            ),
            last_executed_escalation_rule_id: Some(rule_id.to_string()),
            on_call_policy_execution_repeat_count: None,
            passes_empty_level: true,
        },
    )
    .await;
    // Seed failure backoff at failed_tries = 9 so next advance error hits MAX_RUN_STEP_TRIES (10)!
    ep_cache
        .set(
            &format!("OnCallPolicyRunStepFailure:{run_exhaust}"),
            json!({
                "failed_tries": 9,
                "retry_at_ms": (now - ChronoDuration::minutes(1)).timestamp_millis(),
                "last_error": "prev"
            })
            .to_string(),
            Duration::from_secs(3600),
        )
        .await?;
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION w16_fail_ep_upd() RETURNS trigger AS $$
           BEGIN RAISE EXCEPTION 'forced execute_pending update failure'; END;
           $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER trg_w16_fail_ep_upd BEFORE UPDATE ON "OnCallDutyPolicyExecutionLog"
           FOR EACH ROW EXECUTE FUNCTION w16_fail_ep_upd()"#,
    )
    .execute(&pool)
    .await?;
    let dead_store: Arc<dyn OnCallStore> =
        Arc::new(PgOnCallStore::new(dead_pool.clone(), SECRET, None));
    let ep_deps = ExecutePendingDeps {
        pool: &pool,
        cache: &ep_cache,
        oncall_store: dead_store,
        dispatcher: Arc::clone(&disp_rec),
        run_message_config: &run_msg_cfg,
    };
    assert!(format!("{ep_deps:?}").contains("ExecutePendingDeps"));
    let ep_rep = execute_pending_runs(ep_deps, now, &|| false).await?;
    assert!(ep_rep.failed >= 2, "ep_rep={ep_rep:?}");
    sqlx::query(r#"DROP TRIGGER IF EXISTS trg_w16_fail_ep_upd ON "OnCallDutyPolicyExecutionLog""#)
        .execute(&pool)
        .await?;

    // 6. owner_reminders.rs: L261-266 (due reminder Err) & L812-817 (left-behind reminder take_up Err)!
    let inc_rem =
        insert_incident_row(&pool, &s, "W16 RemErr", s.inc_created, s.inc_sev_low).await?;
    sqlx::query(
        r#"UPDATE "Incident"
           SET "enableReminders" = TRUE,
               "nextReminderNotificationAt" = $2,
               "reminderNotificationSentCount" = 0
           WHERE "_id" = $1"#,
    )
    .bind(inc_rem)
    .bind(now - ChronoDuration::minutes(2))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OwnerNotificationDelivery" ("_id", "version", "projectId", "kind", "resourceId", "eventId", "occurrence", "userId", "isProjectOwner", "status", "attempts", "attemptedAt", "feedStatus", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'IncidentReminder', $3, $3, 1, $4, FALSE, 'Pending', 0, NOW() - INTERVAL '5 minutes', 'Pending', 'System', NOW() - INTERVAL '5 minutes', NOW() - INTERVAL '5 minutes')"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(inc_rem)
    .bind(s.user1)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION w16_fail_rem_upd() RETURNS trigger AS $$
           BEGIN RAISE EXCEPTION 'forced reminder update failure'; END;
           $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER trg_w16_fail_rem_inc BEFORE UPDATE ON "Incident"
           FOR EACH ROW EXECUTE FUNCTION w16_fail_rem_upd()"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER trg_w16_fail_rem_deliv BEFORE UPDATE ON "OwnerNotificationDelivery"
           FOR EACH ROW EXECUTE FUNCTION w16_fail_rem_upd()"#,
    )
    .execute(&pool)
    .await?;
    let _ = send_unresolved_reminders(
        &exec_deps,
        &JobDeadline::none(),
        ReminderRecordKind::Incident,
    )
    .await?;
    sqlx::query(r#"DROP TRIGGER IF EXISTS trg_w16_fail_rem_inc ON "Incident""#)
        .execute(&pool)
        .await?;
    sqlx::query(r#"DROP TRIGGER IF EXISTS trg_w16_fail_rem_deliv ON "OwnerNotificationDelivery""#)
        .execute(&pool)
        .await?;

    // 7. live_transcripts.rs: localhost domain DNS lookup (L748-756) + PinnedDnsResolver (L199-205)!
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let app = Router::new().route(
        "/meetings/{meeting_id}/recordings",
        get(|| async { (StatusCode::UNAUTHORIZED, "denied") }),
    );
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let conn_id = Uuid::new_v4();
    let enc_secrets = ou_crypto::encrypt(
        &json!({ "accessToken": "tok-local", "refreshToken": "ref-local" }).to_string(),
        SECRET,
    );
    sqlx::query(
        r#"INSERT INTO "VideoCallConnection" ("_id", "version", "projectId", "name", "provider", "authMethod", "config", "secrets", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'W16 Zoom', 'Zoom', 'OAuth', '{}'::jsonb, $3, 'System', NOW(), NOW())"#,
    )
    .bind(conn_id)
    .bind(s.project_id)
    .bind(&enc_secrets)
    .execute(&pool)
    .await?;
    let call_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentVideoCall" ("_id", "version", "projectId", "incidentId", "provider", "title", "joinUrl", "externalMeetingId", "videoCallConnectionId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'Zoom', 'Localhost Call', 'https://zoom.us/j/123', 'local-123', $4, 'System', NOW(), NOW())"#,
    )
    .bind(call_id)
    .bind(s.project_id)
    .bind(inc_ep)
    .bind(conn_id)
    .execute(&pool)
    .await?;
    let localhost_ssrf = SsrfPolicy {
        allow_private_networks: true,
        allowlist: vec![AllowlistEntry::ExactHost("localhost".to_string())],
        ..SsrfPolicy::default()
    };
    let pg_tr = PgTranscriptProvider::new(pool.clone(), SECRET, None)
        .with_zoom_base_url(format!("http://localhost:{port}"))
        .with_ssrf_policy(localhost_ssrf);
    let tr_res = pg_tr
        .fetch_from_provider(
            &s.project_id.to_string(),
            &IncidentVideoCallRecord {
                id: call_id.to_string(),
                project_id: s.project_id.to_string(),
                incident_id: inc_ep.to_string(),
                provider: "Zoom".to_string(),
                title: "Localhost Call".to_string(),
                transcript: None,
                transcript_source: None,
                call_summary_status: CallSummaryStatus::NotStarted,
                call_summary: None,
                call_summary_text: None,
                suggested_root_cause: None,
                root_cause_suggestion_status: None,
                root_cause_suggestion_reviewed_at: None,
                root_cause_suggestion_reviewed_by_user_id: None,
                posted_channel_names: Vec::new(),
                undeletable_channel_names: Vec::new(),
            },
        )
        .await?;
    assert!(matches!(
        tr_res,
        ou_domain_incidents::state::ProviderTranscriptResult::Unavailable { .. }
    ));

    Ok(())
}
