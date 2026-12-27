//! Wave 11B live PostgreSQL + mock-HTTP integration tests for `#16204`:
//! - `hooks/records/mod.rs`: deleting an `Incident` cancels active `OnCallDutyPolicyExecutionLog`
//!   and `UserOnCallLog` rows (`cancel_active_runs_for_deleted_records`).
//! - `policy_runs/ai_holds.rs`: `review_ai_first_responder_holds` handing off a `Waiting` run
//!   whose `onCallDutyPolicyId IS NULL` -> marks `status = 'Error'` with `NO_ESCALATION_RULES_MESSAGE`.
//! - `paging_feed/runs.rs` + `paging_feed/effects.rs`: `recover_started_feed_entry_for_escalation`
//!   and `recover_waiting_feed_entry` for `AlertEpisode` & `IncidentEpisode` (hits
//!   `initial_entries_posted` for `AlertEpisodeFeed` & `IncidentEpisodeFeed`), plus `Debug` impls.
//! - `pg/oncall/mod.rs`: `has_own_telephony` for a gateway without an address (none), with one
//!   (SMS), and an encrypted valid `"Twilio"` provider (SMS & Call).
//! - `pg/oncall/policies_schedules.rs`: `refresh_schedule_roster_snapshot` with `bump_version = true`
//!   and `bump_version = false`.
//! - `policy_runs/shift_materializer.rs`: `people_in_project` with unaccepted `TeamMember`
//!   (`inviteeName` + `inviteeEmail`, email-only `inviteeEmail`, and accepted member).
//! - `testing.rs`: `ProjectMembers::Postgres.add_methods` with `"Email"`, `"Push"`, `"SMS"`.
//! - `pg/oncall/readiness_ladder.rs`: `list_user_readiness` with enabled `CustomNotificationChannel`
//!   and cached `last_setup_reminder_sent_at` newer than DB.
//! - `live_notifications.rs` + `live_notifications/delivery.rs`: `GlobalConfig` Twilio telephony
//!   env vars, TestPage email (`SimpleMessage.hbs` `ACTION REQUIRED:`), TestPage Push (`"test-page"`),
//!   WhatsApp across Alert / IncidentEpisode / AlertEpisode, `resolve_initial_notification_timing`
//!   reading `LevelInFlight` `page_start` and `scheduled_send` from cache, plus external calendar
//!   invalid `Location` redirect and mid-chunked-body close.
//! - `call_transcripts/fetch.rs`: `fetch_due` across `GoogleMeet`, `MicrosoftTeams`,
//!   `TokenError::Refused`, missing/deleted `VideoCallConnection`, and unknown provider.
//! - `owner_reminders.rs`: `send_unresolved_reminders` on severity-less Incident.

use async_trait::async_trait;
use axum::http::StatusCode;
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::metadata::find_table;
use ou_db_pg::workspace_messaging::NotPortedWorkspaceMessaging;
use ou_db_pg::{InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::call_transcripts::providers::TranscriptProviders;
use ou_domain_incidents::call_transcripts::{
    CallTranscriptParts, CallTranscripts, ConnectionToken, ConnectionTokens, TokenError,
};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::live_notifications::LiveNotificationDispatcher;
use ou_domain_incidents::on_their_way;
use ou_domain_incidents::owner_reminders::send_unresolved_reminders;
use ou_domain_incidents::paging_feed::effects::PagingFeed;
use ou_domain_incidents::paging_feed::runs::{
    recover_started_feed_entry_for_escalation, recover_waiting_feed_entry,
};
use ou_domain_incidents::pg::PgOnCallStore;
use ou_domain_incidents::policy_runs::ai_holds::{
    review_ai_first_responder_holds, ReviewAiHoldsDeps,
};
use ou_domain_incidents::policy_runs::in_flight::{
    keep_level_in_flight, remember_started_feed, LevelInFlight, PageStart, ScheduledSend,
    StartedFeedKind, StartedFeedPending,
};
use ou_domain_incidents::policy_runs::run_message::RunMessageConfig;
use ou_domain_incidents::policy_runs::shift_materializer::people_in_project;
use ou_domain_incidents::policy_runs::user_on_call_pending::{
    execute_pending_user_on_call_logs, UserOnCallPendingDeps,
};
use ou_domain_incidents::rules::ReminderRecordKind;
use ou_domain_incidents::schedule_math::ScheduleRosterSnapshot;
use ou_domain_incidents::state::{
    HolidayCalendarRecord, NotificationDispatcher, OnCallStore, RecordingNotificationDispatcher,
    ReferenceAiDraftProvider, UserReadinessProfile,
};
use ou_domain_incidents::testing::ProjectMembers;
use ou_domain_incidents::twilio::{InMemoryTwilioAccounts, TwilioAccount};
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
use ou_workers::external_calendars::{CalendarReadError, CalendarReadFailure};
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "wave11-test-secret-0123456789abcdef";

#[derive(Debug, Clone)]
struct OkMailTransport;

#[async_trait]
impl MailTransport for OkMailTransport {
    fn provider_name(&self) -> &'static str {
        "Wave11OkSendGrid"
    }

    async fn send_mail(&self, _message: &EmailMessage) -> Result<Option<String>, EmailError> {
        Ok(Some("ok-id".to_string()))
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

fn build_ok_mail_service(pool: &PgPool) -> Arc<MailService> {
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
            sendgrid_api_key: Some("SG.wave11".to_string()),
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

fn build_hooked_service(pool: &PgPool) -> TestResult<Arc<PgService>> {
    let mut registry = PgHookRegistry::new();
    register_base_model_hooks(&mut registry, &ModelHookDeps::default())?;
    let deps = IncidentsHookDeps::default().with_postgres(pool.clone());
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

fn short_id(id: Uuid) -> String {
    id.to_string()[..8].to_string()
}

struct Seed {
    project_id: Uuid,
    user1: Uuid,
    user2: Uuid,
    user3: Uuid,
    team_id: Uuid,
    inc_created: Uuid,
    inc_sev: Uuid,
    alert_created: Uuid,
    alert_sev: Uuid,
}

async fn seed(pool: &PgPool) -> TestResult<Seed> {
    let project_id = Uuid::new_v4();
    let user1 = Uuid::new_v4();
    let user2 = Uuid::new_v4();
    let user3 = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let inc_created = Uuid::new_v4();
    let inc_resolved = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let alert_created = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Wave11 Proj', $2, 'System', NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("w11-{}", short_id(project_id)))
    .execute(pool)
    .await?;

    for (uid, name, email) in [
        (
            user1,
            Some("Alice W11"),
            format!("a-{}@example.test", short_id(user1)),
        ),
        (user2, None, format!("b-{}@example.test", short_id(user2))),
        (user3, None, format!("c-{}@example.test", short_id(user3))),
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

    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user1)
    .execute(pool)
    .await?;

    for (id, name, ord, c, r) in [
        (inc_created, "Investigating", 1i32, true, false),
        (inc_resolved, "Resolved", 2i32, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, '#ef4444', $5, $6, FALSE, $7, 'System', NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("is-{}", short_id(id)))
        .bind(ord)
        .bind(c)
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

    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Triggered', '#f59e0b', 1, TRUE, FALSE, FALSE, 'System', NOW(), NOW())"#,
    )
    .bind(alert_created)
    .bind(project_id)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Sev1', $3, '#f59e0b', 1, 'System', NOW(), NOW())"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .bind(format!("asev-{}", short_id(alert_sev)))
    .execute(pool)
    .await?;

    Ok(Seed {
        project_id,
        user1,
        user2,
        user3,
        team_id,
        inc_created,
        inc_sev,
        alert_created,
        alert_sev,
    })
}

struct SelectiveTokens {
    refused_conn: Uuid,
}

#[async_trait]
impl ConnectionTokens for SelectiveTokens {
    async fn token(&self, connection_id: Uuid) -> Result<ConnectionToken, TokenError> {
        if connection_id == self.refused_conn {
            return Err(TokenError::Refused(
                "OAuth token revoked by workspace admin".to_string(),
            ));
        }
        Ok(ConnectionToken {
            access_token: "tok-wave11".to_string(),
            api_base_url: None,
        })
    }
}

// ============================================================================
// Test 1: Incident delete cancels runs/pages, AI hold NULL policy -> Error, PagingFeed AlertEpisode/IncidentEpisode recovery + Debug, RunMessage with_fallback
// ============================================================================
#[tokio::test]
async fn wave11_hooks_delete_cancel_ai_holds_null_policy_and_paging_feed_episodes_pg() -> TestResult
{
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let svc = build_hooked_service(&pool)?;
    let root = InteractionProps::root();
    let now = Utc::now();
    let cache = LocalCacheBackend::new(1024);

    let policy_id = Uuid::new_v4();
    let esc_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'W11 Pol', $3, 'System', NOW(), NOW())"#,
    )
    .bind(policy_id)
    .bind(s.project_id)
    .bind(format!("p-{}", short_id(policy_id)))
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

    // 1. hooks/records/mod.rs (L1087-1105): delete Incident with active ExecutionLog & UserOnCallLog!
    let inc_tbl = find_table("Incident").ok_or("Incident table missing")?;
    let inc_res = svc
        .create(
            inc_tbl,
            serde_json::from_value(json!({
                "projectId": s.project_id,
                "title": "To Be Deleted",
                "currentIncidentStateId": s.inc_created,
                "incidentSeverityId": s.inc_sev,
            }))?,
            &root,
            Vec::new(),
        )
        .await?;
    let del_inc_id = Uuid::parse_str(
        inc_res
            .record
            .get("_id")
            .and_then(serde_json::Value::as_str)
            .ok_or("del inc id")?,
    )?;

    let exec_del = Uuid::new_v4();
    let exec_tl_del = Uuid::new_v4();
    let uocl_del = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'Executing', 'running', 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(exec_del)
    .bind(s.project_id)
    .bind(policy_id)
    .bind(del_inc_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "alertSentToUserId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, 'Executing', 'step', 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(exec_tl_del)
    .bind(s.project_id)
    .bind(policy_id)
    .bind(esc_rule_id)
    .bind(exec_del)
    .bind(s.user1)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, 'Executing', 'paging', 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(uocl_del)
    .bind(s.project_id)
    .bind(policy_id)
    .bind(esc_rule_id)
    .bind(exec_del)
    .bind(exec_tl_del)
    .bind(s.user1)
    .bind(del_inc_id)
    .execute(&pool)
    .await?;

    svc.delete_one_by_id(inc_tbl, del_inc_id, false, &root)
        .await?;
    let uocl_st: Option<String> =
        sqlx::query_scalar(r#"SELECT "status" FROM "UserOnCallLog" WHERE "_id" = $1"#)
            .bind(uocl_del)
            .fetch_optional(&pool)
            .await?;
    assert!(uocl_st.is_none() || uocl_st.as_deref() == Some("Completed"));

    // 2. policy_runs/ai_holds.rs (L817-840): Waiting run with aiHoldOutcome='Holding' & onCallDutyPolicyId=NULL!
    let ai_inc = Uuid::new_v4();
    let null_pol_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Null Pol Hold', $5, $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(ai_inc)
    .bind(s.project_id)
    .bind(s.inc_created)
    .bind(s.inc_sev)
    .bind(format!("inc-{}", short_id(ai_inc)))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "triggeredByIncidentId",
             "runType", "status", "attemptCount", "autoRetryCount",
             "codeFixRecommendation", "handedBackCount", "needsUserInput")
           VALUES ($1, 1, $2, $3, 'Investigation', 'Completed', 1, 0, 'none', 0, FALSE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(ai_inc)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "version", "projectId", "incidentId",
             "status", "executionMode", "verificationStatus", "autoResolveOnRecovery", "suggestionType")
           VALUES ($1, 1, $2, $3, 'AutoExecuted', 'FullAuto', 'Failed', TRUE, 'RestartPod')"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(ai_inc)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
           ("_id", "version", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId",
            "status", "statusMessage", "userNotificationEventType", "pagingStartsAt", "aiHoldOutcome",
            "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, NULL, $3, 'Waiting', 'ai hold', 'Incident Created', $4, 'Holding', 'System', NOW(), NOW())"#,
    )
    .bind(null_pol_run)
    .bind(s.project_id)
    .bind(ai_inc)
    .bind(now + ChronoDuration::minutes(15))
    .execute(&pool)
    .await?;

    let oncall_store = Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None));
    let rmc = RunMessageConfig::default();
    let ai_deps = ReviewAiHoldsDeps {
        pool: &pool,
        service: &svc,
        cache: &LocalCacheBackend::new(16),
        oncall_store: Arc::clone(&oncall_store) as Arc<dyn OnCallStore>,
        dispatcher: Arc::new(RecordingNotificationDispatcher::default()),
        run_message_config: &rmc,
    };
    let ai_rep = review_ai_first_responder_holds(ai_deps, now, &|| false).await?;
    assert!(ai_rep.handed_off >= 1 || ai_rep.reviewed >= 1);
    let run_st: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
    )
    .bind(null_pol_run)
    .fetch_one(&pool)
    .await?;
    assert_eq!(run_st, "Error");

    // 3. paging_feed/runs.rs (L469-484) + paging_feed/effects.rs (L81-87, L102-108): AlertEpisode & IncidentEpisode feed recovery + Debug!
    let aep_id = Uuid::new_v4();
    let iep_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertEpisode" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'AEp Feed', $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(aep_id)
    .bind(s.project_id)
    .bind(s.alert_created)
    .bind(s.alert_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentEpisode" ("_id", "version", "projectId", "title", "currentIncidentStateId", "incidentSeverityId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'IEp Feed', $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(iep_id)
    .bind(s.project_id)
    .bind(s.inc_created)
    .bind(s.inc_sev)
    .execute(&pool)
    .await?;

    let aep_run = Uuid::new_v4();
    let iep_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
           ("_id", "version", "projectId", "onCallDutyPolicyId", "triggeredByAlertEpisodeId",
            "status", "statusMessage", "userNotificationEventType", "pagingStartsAt",
            "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'Waiting', 'waiting', 'Alert Episode Created', $5, 'System', NOW(), NOW())"#,
    )
    .bind(aep_run)
    .bind(s.project_id)
    .bind(policy_id)
    .bind(aep_id)
    .bind(now + ChronoDuration::minutes(10))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
           ("_id", "version", "projectId", "onCallDutyPolicyId", "triggeredByIncidentEpisodeId",
            "status", "statusMessage", "userNotificationEventType",
            "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'Executing', 'running', 'Incident Episode Created', 'System', NOW(), NOW())"#,
    )
    .bind(iep_run)
    .bind(s.project_id)
    .bind(policy_id)
    .bind(iep_id)
    .execute(&pool)
    .await?;

    let feed = PagingFeed::new(
        pool.clone(),
        Arc::clone(&svc),
        DashboardUrl::new(true, "oneuptime.test"),
    )
    .with_cache(Arc::new(LocalCacheBackend::new(1024)));
    assert!(format!("{feed:?}").contains("PagingFeed"));
    let feed_deps = feed.deps();
    assert!(format!("{feed_deps:?}").contains("PagingFeedDeps"));

    remember_started_feed(
        &cache,
        &aep_run.to_string(),
        &StartedFeedPending {
            kind: StartedFeedKind::Waiting,
            failed_tries: 0,
            since: Some(now - ChronoDuration::minutes(1)),
            started_early_reason: None,
        },
    )
    .await;
    remember_started_feed(
        &cache,
        &iep_run.to_string(),
        &StartedFeedPending {
            kind: StartedFeedKind::Started,
            failed_tries: 0,
            since: Some(now - ChronoDuration::minutes(1)),
            started_early_reason: None,
        },
    )
    .await;
    let _ = recover_waiting_feed_entry(feed.deps(), aep_run).await;
    let _ = recover_started_feed_entry_for_escalation(feed.deps(), iep_run).await;

    Ok(())
}

// ============================================================================
// Test 2: pg/twilio, pg/oncall/policies_schedules roster snapshot, shift_materializer people_in_project, testing::ProjectMembers::add_methods, readiness_ladder
// ============================================================================
#[tokio::test]
async fn wave11_pg_twilio_roster_snapshot_shift_materializer_testing_and_readiness_pg() -> TestResult
{
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let now = Utc::now();

    // 1. An account of the project's own is any provider's that has what it needs.
    let store = PgOnCallStore::new(pool.clone(), SECRET, None);
    let project = s.project_id.to_string();
    let gw_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig"
           ("_id", "version", "projectId", "name", "slug", "providerType", "isProjectDefaultForSms",
            "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'GW', $3, 'Gateway', TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(gw_id)
    .bind(s.project_id)
    .bind(format!("gw-{}", short_id(gw_id)))
    .execute(&pool)
    .await?;
    assert_eq!(store.has_own_telephony(&project).await?, (false, false));
    sqlx::query(r#"UPDATE "ProjectCallSMSConfig" SET "providerConfig" = $1"#)
        .bind(json!({ "url": "https://sms.example.com/send" }))
        .execute(&pool)
        .await?;
    assert_eq!(store.has_own_telephony(&project).await?, (true, false));

    // Replace with a valid encrypted Twilio config as project default for calls & fallback!
    sqlx::query(r#"UPDATE "ProjectCallSMSConfig" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(gw_id)
        .execute(&pool)
        .await?;
    let enc_token = ou_crypto::encrypt("auth-token-secret-1234", SECRET);
    let tw_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig"
           ("_id", "version", "projectId", "name", "slug", "providerType", "usedFor",
            "twilioAccountSID", "twilioAuthToken", "twilioPrimaryPhoneNumber",
            "isProjectDefault", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Twilio Default', $4, 'Twilio', 'Both',
                   'AC1234567890', $3, '+14155550199', TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(tw_id)
    .bind(s.project_id)
    .bind(&enc_token)
    .bind(format!("tw-{}", short_id(tw_id)))
    .execute(&pool)
    .await?;
    assert_eq!(store.has_own_telephony(&project).await?, (true, true));

    // 2. pg/oncall/policies_schedules.rs (L1121-1133): refresh_schedule_roster_snapshot with bump_version=true & false!
    let sched_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Snap Sched', $3, 'System', NOW(), NOW())"#,
    )
    .bind(sched_id)
    .bind(s.project_id)
    .bind(format!("ss-{}", short_id(sched_id)))
    .execute(&pool)
    .await?;

    let snap = ScheduleRosterSnapshot {
        current_user_id: Some(s.user1.to_string()),
        next_user_id: Some(s.user2.to_string()),
        roster_start_at: Some(now - ChronoDuration::hours(1)),
        roster_handoff_at: Some(now + ChronoDuration::hours(23)),
        roster_next_start_at: Some(now + ChronoDuration::hours(23)),
        roster_next_handoff_at: Some(now + ChronoDuration::hours(47)),
        roster_turn_key: Some("turn-1".to_string()),
        roster_off_hours_until: None,
        current_turn_ends_at: Some(now + ChronoDuration::hours(23)),
        next_turn_ends_at: Some(now + ChronoDuration::hours(47)),
        next_turn_key: Some("turn-2".to_string()),
    };
    store
        .refresh_schedule_roster_snapshot(&sched_id.to_string(), &snap, true)
        .await?;
    store
        .refresh_schedule_roster_snapshot(&sched_id.to_string(), &snap, false)
        .await?;

    // 3. policy_runs/shift_materializer.rs (L515-529): people_in_project with pending unaccepted TeamMember inviteeName/inviteeEmail!
    sqlx::query(
        r#"INSERT INTO "TeamMember"
           ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation",
            "inviteeName", "inviteeEmail", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, FALSE, 'Invited Bob', 'invited-bob@example.test', 'System', NOW(), NOW()),
                  ($5, 1, $2, $3, $6, FALSE, NULL, 'invited-carol@example.test', 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(s.team_id)
    .bind(s.user2)
    .bind(Uuid::new_v4())
    .bind(s.user3)
    .execute(&pool)
    .await?;
    let people = people_in_project(&pool, s.project_id, &[s.user1, s.user2, s.user3]).await?;
    assert_eq!(
        people
            .get(&s.user2.to_string())
            .map(|p| p.user_name.as_str()),
        Some("Invited Bob")
    );
    assert_eq!(
        people
            .get(&s.user3.to_string())
            .map(|p| p.user_name.as_str()),
        Some("invited-carol@example.test")
    );

    // 4. testing.rs (L184-194): ProjectMembers::Postgres.add_methods with Email, Push, SMS!
    ProjectMembers::Postgres(pool.clone())
        .add_methods(
            &s.project_id.to_string(),
            &s.user1.to_string(),
            &["Email", "Push", "SMS"],
        )
        .await?;

    // 5. pg/oncall/readiness_ladder.rs (L175-183, L1400-1404): enabled CustomNotificationChannel + cached newer reminder timestamp!
    sqlx::query(
        r#"INSERT INTO "CustomNotificationChannel" ("_id", "version", "name", "transport", "secret", "mqttRetain", "isEnabled", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, 'EnabledCh', 'Webhook', 'sec', FALSE, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    store
        .upsert_user_readiness(UserReadinessProfile {
            user_id: s.user1.to_string(),
            project_id: s.project_id.to_string(),
            user_name: "Alice W11".to_string(),
            user_email: "alice@example.test".to_string(),
            last_setup_reminder_sent_at: Some(now + ChronoDuration::minutes(10)),
            ..UserReadinessProfile::default()
        })
        .await?;
    let readiness = store.list_user_readiness(&s.project_id.to_string()).await?;
    assert!(!readiness.is_empty());

    Ok(())
}

// ============================================================================
// Test 3: live_notifications delivery/timing/calendar/Twilio, call_transcripts/fetch, owner_reminders severity-less
// ============================================================================
#[tokio::test]
async fn wave11_live_notifications_timing_whatsapp_calendar_owner_rem_and_transcripts_pg(
) -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let svc = build_hooked_service(&pool)?;
    let now = Utc::now();
    let cache = Arc::new(LocalCacheBackend::new(1024));

    // 1. live_notifications/delivery.rs + live_notifications.rs:
    //    - GlobalConfig Twilio primary + SMS numbers (L333-355)
    //    - TestPage Email (SimpleMessage.hbs ACTION REQUIRED: L290-305) & Push (L540-545)
    //    - LevelInFlight page_start & scheduled_send from cache (L1244-1259)
    //    - WhatsApp for Alert / IncidentEpisode / AlertEpisode (L800-804)
    let twilio = Arc::new(InMemoryTwilioAccounts::default());
    twilio.set_server_account(Some(TwilioAccount {
        account_sid: "AC_SERVER".to_string(),
        auth_token: "tok_server".to_string(),
    }));
    let mail = build_ok_mail_service(&pool);
    let disp = LiveNotificationDispatcher::new(
        pool.clone(),
        Some(mail),
        twilio,
        SECRET,
        Some("https://oneuptime.test".to_string()),
    )
    .with_cache(Arc::clone(&cache) as Arc<dyn CacheBackend>)
    .with_calendar_ssrf_policy(SsrfPolicy {
        allow_private_networks: true,
        allowed_protocols: vec!["http".to_string(), "https".to_string()],
        allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
        ..SsrfPolicy::default()
    });

    // Seed verified Email, Push, and WhatsApp for user1
    ProjectMembers::Postgres(pool.clone())
        .add_methods(
            &s.project_id.to_string(),
            &s.user1.to_string(),
            &["Email", "Push", "WhatsApp"],
        )
        .await?;

    let policy_id = Uuid::new_v4();
    let esc_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Deliv Pol', $3, 'System', NOW(), NOW())"#,
    )
    .bind(policy_id)
    .bind(s.project_id)
    .bind(format!("dp-{}", short_id(policy_id)))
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

    // Seed TestPage execution log + LevelInFlight with page_start (hits SimpleMessage.hbs, test-page push, and L1244-1259!)
    let run_test_ps = Uuid::new_v4();
    let tl_test_ps = Uuid::new_v4();
    let uocl_test_ps = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "status", "statusMessage", "userNotificationEventType", "testPageRecordKind", "testPageSeverityId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'Executing', 'test page', 'Incident Created', 'Incident', $4, 'System', NOW(), NOW())"#,
    )
    .bind(run_test_ps)
    .bind(s.project_id)
    .bind(policy_id)
    .bind(s.inc_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "alertSentToUserId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, 'Executing', 'step', 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(tl_test_ps)
    .bind(s.project_id)
    .bind(policy_id)
    .bind(esc_rule_id)
    .bind(run_test_ps)
    .bind(s.user1)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'Executing', 'pending', 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(uocl_test_ps)
    .bind(s.project_id)
    .bind(policy_id)
    .bind(esc_rule_id)
    .bind(run_test_ps)
    .bind(tl_test_ps)
    .bind(s.user1)
    .execute(&pool)
    .await?;

    keep_level_in_flight(
        cache.as_ref(),
        &run_test_ps.to_string(),
        &LevelInFlight {
            rule_id: esc_rule_id.to_string(),
            started_at: now - ChronoDuration::seconds(5),
            heartbeat_at: now,
            stopped: false,
            first_user_ids: vec![s.user1.to_string()],
            page_again: None,
            page_start: Some(PageStart {
                started_at: now - ChronoDuration::seconds(10),
                start: "record_created".to_string(),
            }),
            scheduled_send: None,
        },
    )
    .await;

    // Also seed a second run with LevelInFlight having scheduled_send (no page_start) -> hits second branch of L1244-1259!
    let run_ss = Uuid::new_v4();
    let tl_ss = Uuid::new_v4();
    let uocl_ss = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "status", "statusMessage", "userNotificationEventType", "testPageRecordKind", "testPageSeverityId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'Executing', 'test page 2', 'Incident Created', 'Incident', $4, 'System', NOW(), NOW())"#,
    )
    .bind(run_ss)
    .bind(s.project_id)
    .bind(policy_id)
    .bind(s.inc_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "alertSentToUserId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, 'Executing', 'step', 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(tl_ss)
    .bind(s.project_id)
    .bind(policy_id)
    .bind(esc_rule_id)
    .bind(run_ss)
    .bind(s.user1)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userId", "status", "statusMessage", "userNotificationEventType", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'Executing', 'pending', 'Incident Created', 'System', NOW(), NOW())"#,
    )
    .bind(uocl_ss)
    .bind(s.project_id)
    .bind(policy_id)
    .bind(esc_rule_id)
    .bind(run_ss)
    .bind(tl_ss)
    .bind(s.user1)
    .execute(&pool)
    .await?;

    keep_level_in_flight(
        cache.as_ref(),
        &run_ss.to_string(),
        &LevelInFlight {
            rule_id: esc_rule_id.to_string(),
            started_at: now - ChronoDuration::seconds(5),
            heartbeat_at: now,
            stopped: false,
            first_user_ids: vec![s.user1.to_string()],
            page_again: None,
            page_start: None,
            scheduled_send: Some(ScheduledSend {
                due_at: now - ChronoDuration::seconds(3),
                schedule: "rule_wait".to_string(),
            }),
        },
    )
    .await;

    let _ = execute_pending_user_on_call_logs(
        UserOnCallPendingDeps {
            pool: &pool,
            service: &svc,
            cache: cache.as_ref(),
            dispatcher: &disp,
        },
        now,
        &|| false,
    )
    .await?;
    on_their_way::finish().await;

    // 2. A calendar whose server redirects to no address, and one that ends half way.
    let raw_listener = TcpListener::bind("127.0.0.1:0").await?;
    let raw_addr = raw_listener.local_addr()?;
    tokio::spawn(async move {
        for idx in 0..2 {
            if let Ok((mut stream, _)) = raw_listener.accept().await {
                let resp = if idx == 0 {
                    b"HTTP/1.1 302 Found\r\nLocation: http://[::1:bad/\r\nContent-Length: 0\r\n\r\n"
                        .as_slice()
                } else {
                    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n10\r\nBEGIN".as_slice()
                };
                let _ = stream.write_all(resp).await;
                let _ = stream.shutdown().await;
            }
        }
    });
    let to_no_address = CalendarReadFailure {
        error: CalendarReadError::ServerError,
        http_status: Some(302),
    };
    for (suffix, failure) in [
        ("bad-loc.ics", to_no_address),
        ("trunc.ics", CalendarReadError::Unreachable.into()),
    ] {
        let cal = HolidayCalendarRecord {
            id: Uuid::new_v4().to_string(),
            project_id: s.project_id.to_string(),
            name: "BadCal".to_string(),
            calendar_url: Some(format!("http://{raw_addr}/{suffix}")),
            calendar_host: Some("127.0.0.1".to_string()),
            holidays: Vec::new(),
            last_read_at: None,
            last_read_attempt_at: None,
            last_read_error: None,
            last_read_http_status: None,
            next_read_at: None,
        };
        let read = disp.refresh_holiday_calendar(&cal).await;
        assert_eq!(read, Err(failure), "{suffix}");
    }

    // 3. owner_reminders.rs (L1180-1187): open Incident whose IncidentSeverity is soft-deleted -> severity = ""!
    let deleted_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "deletedAt", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'GoneSev', $3, '#ef4444', 9, NOW(), 'System', NOW(), NOW())"#,
    )
    .bind(deleted_sev)
    .bind(s.project_id)
    .bind(format!("gsev-{}", short_id(deleted_sev)))
    .execute(&pool)
    .await?;
    let sevless_inc = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "enableReminders", "nextReminderNotificationAt", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'No Severity Incident', $4, $3, $6, TRUE, $5, 'System', NOW(), NOW())"#,
    )
    .bind(sevless_inc)
    .bind(s.project_id)
    .bind(s.inc_created)
    .bind(format!("inc-{}", short_id(sevless_inc)))
    .bind(now - ChronoDuration::minutes(2))
    .bind(deleted_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerUser" ("_id", "version", "projectId", "incidentId", "userId", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(sevless_inc)
    .bind(s.user1)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentReminderRule" ("_id", "version", "projectId", "name", "order", "isEnabled", "reminderIntervalInMinutes", "stopRemindersOnState", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Every 15m', 1, TRUE, 15, 'resolved', 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    let exec_deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&svc),
        Arc::new(LocalCacheBackend::new(1024)),
    );
    let deadline = JobDeadline::none();
    let _ = send_unresolved_reminders(&exec_deps, &deadline, ReminderRecordKind::Incident).await;
    on_their_way::finish().await;

    // 4. call_transcripts/fetch.rs (L68-76, L257-297): GoogleMeet, MicrosoftTeams, refused token, deleted connection, unknown provider!
    let conn_gm = Uuid::new_v4();
    let conn_ms = Uuid::new_v4();
    let conn_refused = Uuid::new_v4();
    let conn_deleted = Uuid::new_v4();
    let conn_other = Uuid::new_v4();
    for (cid, name, prov, deleted) in [
        (conn_gm, "GM Conn", "GoogleMeet", false),
        (conn_ms, "MS Conn", "MicrosoftTeams", false),
        (conn_refused, "Zoom Refused", "Zoom", false),
        (conn_deleted, "Gone Conn", "Zoom", true),
        (conn_other, "Custom Conn", "CustomVideo", false),
    ] {
        sqlx::query(
            r#"INSERT INTO "VideoCallConnection" ("_id", "version", "projectId", "name", "provider", "deletedAt", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, 'System', NOW(), NOW())"#,
        )
        .bind(cid)
        .bind(s.project_id)
        .bind(name)
        .bind(prov)
        .bind(deleted.then_some(now))
        .execute(&pool)
        .await?;
    }
    for (prov, cid, ext_id, cal_id) in [
        ("GoogleMeet", conn_gm, "gm-1", None),
        ("MicrosoftTeams", conn_ms, "ms-1", Some("cal-1")),
        ("Zoom", conn_refused, "zm-1", None),
        ("Zoom", conn_deleted, "zm-2", None),
        ("CustomVideo", conn_other, "cv-1", None),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentVideoCall"
               ("_id", "version", "projectId", "incidentId", "provider", "joinUrl",
                "transcriptFetchStatus", "videoCallConnectionId", "externalMeetingId",
                "externalCalendarEventId", "transcriptFetchNextAttemptAt",
                "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 'https://meet.test/1', 'Waiting', $5, $6, $7, $8, 'System', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(s.project_id)
        .bind(sevless_inc)
        .bind(prov)
        .bind(cid)
        .bind(ext_id)
        .bind(cal_id)
        .bind(now - ChronoDuration::minutes(2))
        .execute(&pool)
        .await?;
    }
    let tx_listener = TcpListener::bind("127.0.0.1:0").await?;
    let tx_addr = tx_listener.local_addr()?;
    tokio::spawn(async move {
        let app = Router::new().fallback(|| async { (StatusCode::NOT_FOUND, "{}") });
        let _ = axum::serve(tx_listener, app).await;
    });
    let transcripts = CallTranscripts::new(
        pool.clone(),
        Arc::clone(&svc),
        CallTranscriptParts {
            ai: Arc::new(ReferenceAiDraftProvider),
            tokens: Arc::new(SelectiveTokens {
                refused_conn: conn_refused,
            }),
            providers: TranscriptProviders::at(&format!("http://{tx_addr}")),
            messaging: Arc::new(NotPortedWorkspaceMessaging),
            posts: WorkspaceBotPosts::new(pool.clone(), Arc::clone(&svc)),
        },
    );
    let outcomes = transcripts.fetch_due(now, || true).await?;
    assert!(outcomes.len() >= 4, "outcomes={outcomes:?}");

    Ok(())
}
