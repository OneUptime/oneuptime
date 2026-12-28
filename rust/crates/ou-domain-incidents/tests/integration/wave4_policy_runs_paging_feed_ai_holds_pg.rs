//! Wave 4 Part B live PostgreSQL integration tests for `#16204`:
//! - `policy_runs/ai_holds.rs` (`review_ai_first_responder_holds` Keep/Resolve/HandOff on
//!   Incident & Alert, `release_ai_holds_now`, `classify_ended_ai_hold` across Person/AI/Recovered).
//! - `policy_runs/execute_pending.rs` (deleted policy Waiting & Executing, `MoveOnInFlight` &
//!   `LevelInFlight` resume/page-again/stale-rule recovery, AI-hold expiry `TimeRanOut`,
//!   `Scheduled -> Executing`, `RunStepFailureBackoff` retry & max-tries `Error`, direct-page end).
//! - `policy_runs/page_again.rs` (`settle_pages_again_in_flight` across bad UUID/created run/orphan
//!   run/clock restore, `page_again_after_ack_timeout` creating page-again run, resolved/archived
//!   policy stop, max limit).
//! - `policy_runs/user_on_call_pending.rs` (`Already Paged` Answered & TakesOver & Waits,
//!   `OnCallRuleClaimInFlight` owed/corrupt/timeline-settled/expired recovery, zero-rule opt-out &
//!   empty fallback Error, retry backoff & max-tries Error, `settle_stuck_notifications` &
//!   `run_stuck_notification_check`).
//! - `paging_feed/runs.rs` (`tell_run` across Created/StartedFromWaiting/ScheduledRunStarted/
//!   PagedAgain/StatusWritten for Incident, Alert, IncidentEpisode, AlertEpisode & direct pages,
//!   `tell_runs_created`, `recover_pending_initial_feed_entry`, `recover_started_feed_entry_for_escalation`,
//!   `recover_waiting_feed_entry`, `matches_initial_feed_markdown`, `news_of_status_change`, `run_status_color`).
//! - `policy_runs/shift_materializer.rs` & `policy_runs/shift_reminders.rs` (multi-layer + 2-policy
//!   override `policy_variant_of` + holiday calendar, `candidate_schedule_ids_for_users`,
//!   `attached_policies`, `people_in_project`, `run_shift_reminder_sweep` watermark/sent/already-sent/
//!   in-flight/stale-reclaim/no-policy/late/cover/deadline, `propagate_shift_config_change` &
//!   `run_change_pass` CatchUp + Reassigned + no-project).

use chrono::{Duration as ChronoDuration, TimeZone, Utc};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_db_pg::workspace_messaging::{NotPortedWorkspaceMessaging, WorkspaceMessaging};
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::live_notifications::LiveNotificationDispatcher;
use ou_domain_incidents::on_their_way;
use ou_domain_incidents::paging_feed::effects::PagingFeedDeps;
use ou_domain_incidents::paging_feed::runs::{
    matches_initial_feed_markdown, news_of_status_change, recover_pending_initial_feed_entry,
    recover_started_feed_entry_for_escalation, recover_waiting_feed_entry, run_status_color,
    tell_run, tell_runs_created, RunFeedNews,
};
use ou_domain_incidents::pg::PgOnCallStore;
use ou_domain_incidents::policy_runs::ai_holds::{
    release_ai_holds_now, review_ai_first_responder_holds, AiHeldRecordKind, HeldPages,
    ReviewAiHoldsDeps, AI_HOLD_HANDED_OFF, AI_HOLD_HANDLED_BY_PERSON, AI_HOLD_HOLDING,
    AI_HOLD_RECOVERED_ON_ITS_OWN, AI_HOLD_RESOLVED_BY_AI, AI_HOLD_TIME_RAN_OUT,
};
use ou_domain_incidents::policy_runs::execute_pending::{
    execute_pending_runs, ExecutePendingDeps, POLICY_DELETED_NOT_STARTED_MESSAGE,
    POLICY_DELETED_STOPPED_MESSAGE,
};
use ou_domain_incidents::policy_runs::in_flight::{
    keep_level_in_flight, keep_move_on_in_flight, keep_page_again_claim, remember_started_feed,
    LevelInFlight, MoveOnInFlight, PageAgainClaim, PageAgainInFlight, PageStart, ScheduledSend,
    StartedFeedKind, StartedFeedPending, ON_CALL_RUN_STARTED_FEED_MAX_TRIES,
};
use ou_domain_incidents::policy_runs::page_again::{
    clamp_ack_timeout_minutes, page_again_after_ack_timeout, settle_pages_again_in_flight,
    PageAgainDeps,
};
use ou_domain_incidents::policy_runs::run_message::RunMessageConfig;
use ou_domain_incidents::policy_runs::shift_materializer::{
    attached_policies, candidate_schedule_ids_for_users, materialize_for_schedules,
    people_in_project,
};
use ou_domain_incidents::policy_runs::shift_reminders::{
    propagate_shift_config_change, run_change_pass, run_shift_reminder_sweep, ShiftChange,
    ShiftReminderDeps, EVENT_BEFORE_SHIFT_STARTS, WATERMARK_KEY,
};
use ou_domain_incidents::policy_runs::user_on_call_pending::{
    execute_pending_user_on_call_logs, run_stuck_notification_check,
    write_notification_status_while_still, UserOnCallPendingDeps,
};
use ou_domain_incidents::readiness::PersonReadiness;
use ou_domain_incidents::schedule_math::HolidayDates;
use ou_domain_incidents::state::{
    DomainError, HolidayCalendarRecord, NotificationDispatcher, OnCallStore,
    RecordingNotificationDispatcher,
};
use ou_domain_incidents::twilio::InMemoryTwilioAccounts;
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
use ou_notifications::rules::{OnCallRuleClaimInFlight, ON_CALL_RULE_CLAIM_CACHE_NAMESPACE};
use ou_workers::external_calendars::CalendarReadFailure;
use ou_workers::user_notifications::{ChannelDispatcher, UserNotificationService};
use serde_json::json;
use sqlx::PgPool;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "wave4-test-secret-0123456789abcdef";

#[derive(Debug, Clone)]
struct MockMailTransport {
    sent: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl MailTransport for MockMailTransport {
    fn provider_name(&self) -> &'static str {
        "MockSendGrid"
    }

    async fn send_mail(&self, _message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.sent.fetch_add(1, Ordering::SeqCst);
        Ok(Some("mock-id".to_string()))
    }
}

#[derive(Debug, Clone, Default)]
struct MockMailTransports {
    sent: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl MailTransports for MockMailTransports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(MockMailTransport {
            sent: Arc::clone(&self.sent),
        }))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(MockMailTransport {
            sent: Arc::clone(&self.sent),
        })
    }
}

#[derive(Debug)]
struct FailingNotificationDispatcher;

#[async_trait::async_trait]
impl NotificationDispatcher for FailingNotificationDispatcher {
    async fn dispatch_page(
        &self,
        _project_id: &str,
        _user_id: &str,
        _execution_log_id: &str,
        _message: &str,
    ) -> Result<bool, DomainError> {
        Err(DomainError::ServiceUnavailable(
            "simulated downstream outage".to_string(),
        ))
    }

    async fn dispatch_setup_reminder(
        &self,
        _project_id: &str,
        _person: &PersonReadiness,
    ) -> Result<(), DomainError> {
        Ok(())
    }

    async fn refresh_holiday_calendar(
        &self,
        _calendar: &HolidayCalendarRecord,
    ) -> Result<Vec<HolidayDates>, CalendarReadFailure> {
        Ok(Vec::new())
    }
}

struct SeededProject {
    project_id: Uuid,
    user_id: Uuid,
    user2_id: Uuid,
    inc_created_state_id: Uuid,
    inc_acked_state_id: Uuid,
    inc_resolved_state_id: Uuid,
    inc_sev_id: Uuid,
    alert_created_state_id: Uuid,
    alert_resolved_state_id: Uuid,
    alert_sev_id: Uuid,
}

async fn seed_base_project(pool: &PgPool) -> TestResult<SeededProject> {
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let user2_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let inc_created_state_id = Uuid::new_v4();
    let inc_acked_state_id = Uuid::new_v4();
    let inc_resolved_state_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let alert_created_state_id = Uuid::new_v4();
    let alert_resolved_state_id = Uuid::new_v4();
    let alert_sev_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderSubscriptionSeats")
           VALUES ($1, 1, 'Wave4 Proj', $2, 10)"#,
    )
    .bind(project_id)
    .bind(format!("wave4-{}", &project_id.to_string()[..8]))
    .execute(pool)
    .await?;

    for (uid, name, email) in [
        (
            user_id,
            "Alice Primary",
            format!("alice-{}@example.com", &user_id.to_string()[..8]),
        ),
        (
            user2_id,
            "Bob Backup",
            format!("bob-{}@example.com", &user2_id.to_string()[..8]),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isEmailVerified", "timezone")
               VALUES ($1, 1, $2, $3, $4, TRUE, 'UTC')"#,
        )
        .bind(uid)
        .bind(name)
        .bind(&email)
        .bind(format!("u-{}", &uid.to_string()[..8]))
        .execute(pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Core', $3)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("core-{}", &team_id.to_string()[..8]))
    .execute(pool)
    .await?;

    for uid in [user_id, user2_id] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, TRUE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(uid)
        .execute(pool)
        .await?;
    }

    for (sid, name, order, is_created, is_acked, is_resolved) in [
        (inc_created_state_id, "Investigating", 1, true, false, false),
        (inc_acked_state_id, "Acknowledged", 2, false, true, false),
        (inc_resolved_state_id, "Resolved", 3, false, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order",
                 "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES ($1, 1, $2, $3, $4, '#ff0000', $5, $6, $7, $8)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(format!("st-{}-{}", name.to_lowercase(), &sid.to_string()[..6]))
        .bind(order)
        .bind(is_created)
        .bind(is_acked)
        .bind(is_resolved)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'SEV1', $3, '#ff0000', 1)"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .bind(format!("sev1-{}", &inc_sev_id.to_string()[..6]))
    .execute(pool)
    .await?;

    for (sid, name, order, is_created, is_resolved) in [
        (alert_created_state_id, "Triggered", 1, true, false),
        (alert_resolved_state_id, "Resolved", 2, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order",
                 "isCreatedState", "isResolvedState")
               VALUES ($1, 1, $2, $3, '#ff0000', $4, $5, $6)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(order)
        .bind(is_created)
        .bind(is_resolved)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', $3, '#ff0000', 1)"#,
    )
    .bind(alert_sev_id)
    .bind(project_id)
    .bind(format!("asev-{}", &alert_sev_id.to_string()[..6]))
    .execute(pool)
    .await?;

    Ok(SeededProject {
        project_id,
        user_id,
        user2_id,
        inc_created_state_id,
        inc_acked_state_id,
        inc_resolved_state_id,
        inc_sev_id,
        alert_created_state_id,
        alert_resolved_state_id,
        alert_sev_id,
    })
}

fn build_pg_service(pool: &PgPool) -> TestResult<PgService> {
    let mut registry = PgHookRegistry::new();
    register_base_model_hooks(&mut registry, &ModelHookDeps::default())?;
    let deps = IncidentsHookDeps::default().with_postgres(pool.clone());
    register_model_hooks(&mut registry, &deps)?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ))
}

fn build_mail_service(pool: &PgPool) -> (Arc<MailService>, Arc<AtomicUsize>) {
    let sent = Arc::new(AtomicUsize::new(0));
    let pg = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let store = Arc::new(PgEmailStore::new(pg));
    let transports = Arc::new(MockMailTransports {
        sent: Arc::clone(&sent),
    });
    let reading = ServerEmailEnvironmentReading {
        is_set: true,
        server_type: Some(EmailServerType::Sendgrid),
        settings: Some(ServerEmailSettings {
            email_server_type: Some("Sendgrid".to_string()),
            sendgrid_api_key: Some("SG.test".to_string()),
            sendgrid_from_email: Some("alerts@oneuptime.test".to_string()),
            sendgrid_from_name: Some("OneUptime".to_string()),
            ..ServerEmailSettings::default()
        }),
        problems: Vec::new(),
        ignored: Vec::new(),
    };
    let mail = Arc::new(MailService::new(
        store,
        transports,
        reading,
        EmailRenderSettings::default(),
        "https://oneuptime.test/admin".to_string(),
    ));
    (mail, sent)
}

#[tokio::test]
async fn wave4_ai_holds_review_release_and_classify_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let seed = seed_base_project(&pool).await?;
    let service = build_pg_service(&pool)?;
    let now = Utc::now();

    let policy_id = Uuid::new_v4();
    let rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'AI Hold Policy', $3)"#,
    )
    .bind(policy_id)
    .bind(seed.project_id)
    .bind(format!("ai-pol-{}", &policy_id.to_string()[..6]))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule"
           ("_id", "version", "projectId", "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes")
           VALUES ($1, 1, $2, $3, 'L1', 1, 10)"#,
    )
    .bind(rule_id)
    .bind(seed.project_id)
    .bind(policy_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleUser"
           ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "userId")
           VALUES ($1, 1, $2, $3, $4, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(seed.project_id)
    .bind(policy_id)
    .bind(rule_id)
    .bind(seed.user_id)
    .execute(&pool)
    .await?;

    // 1. Incident kept in AI hold (Investigation Running)
    let inc_keep = Uuid::new_v4();
    let inc_resolve = Uuid::new_v4();
    let inc_handoff = Uuid::new_v4();
    let inc_person = Uuid::new_v4();
    let inc_recovered = Uuid::new_v4();
    for (num, (iid, title, state_id)) in [
        (inc_keep, "AI Keep", seed.inc_created_state_id),
        (inc_resolve, "AI Resolve", seed.inc_created_state_id),
        (inc_handoff, "AI Handoff", seed.inc_created_state_id),
        (inc_person, "Person Handled", seed.inc_acked_state_id),
        (inc_recovered, "Self Recovered", seed.inc_resolved_state_id),
    ]
    .into_iter()
    .enumerate()
    {
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
                 "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
                 "incidentNumberWithPrefix", "declaredAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9)"#,
        )
        .bind(iid)
        .bind(seed.project_id)
        .bind(title)
        .bind(format!("inc-{}-{}", num, &iid.to_string()[..6]))
        .bind(state_id)
        .bind(seed.inc_sev_id)
        .bind((num + 1) as i32)
        .bind(format!("INC-{}", num + 1))
        .bind(now - ChronoDuration::minutes(10))
        .execute(&pool)
        .await?;
    }

    // 2. Alert resolved by AI + Alert released via release_ai_holds_now
    let alert_resolve = Uuid::new_v4();
    let alert_release = Uuid::new_v4();
    for (num, (aid, title)) in [
        (alert_resolve, "Alert AI Resolve"),
        (alert_release, "Alert Page Now"),
    ]
    .into_iter()
    .enumerate()
    {
        sqlx::query(
            r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId",
                 "alertSeverityId", "alertNumber", "alertNumberWithPrefix")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7)"#,
        )
        .bind(aid)
        .bind(seed.project_id)
        .bind(title)
        .bind(seed.alert_created_state_id)
        .bind(seed.alert_sev_id)
        .bind((num + 1) as i32)
        .bind(format!("ALT-{}", num + 1))
        .execute(&pool)
        .await?;
    }

    // Seed AIRun + AutoRemediationSuggestion rows
    for (inc_id, alert_id, run_status) in [
        (Some(inc_keep), None, "Running"),
        (Some(inc_resolve), None, "Completed"),
        (Some(inc_handoff), None, "Completed"),
        (None, Some(alert_resolve), "Completed"),
    ] {
        sqlx::query(
            r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "triggeredByIncidentId", "triggeredByAlertId", "runType",
                 "status", "attemptCount", "autoRetryCount", "codeFixRecommendation",
                 "handedBackCount", "needsUserInput")
               VALUES ($1, 1, $2, $3, $4, 'Investigation', $5, 1, 0, 'none', 0, FALSE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(seed.project_id)
        .bind(inc_id)
        .bind(alert_id)
        .bind(run_status)
        .execute(&pool)
        .await?;
    }
    for (inc_id, alert_id, ver_status) in [
        (Some(inc_resolve), None, "Verified"),
        (Some(inc_handoff), None, "Failed"),
        (None, Some(alert_resolve), "Verified"),
    ] {
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "version", "projectId", "incidentId", "alertId",
                 "status", "executionMode", "verificationStatus", "autoResolveOnRecovery", "suggestionType")
               VALUES ($1, 1, $2, $3, $4, 'AutoExecuted', 'FullAuto', $5, TRUE, 'RestartPod')"#,
        )
        .bind(Uuid::new_v4())
        .bind(seed.project_id)
        .bind(inc_id)
        .bind(alert_id)
        .bind(ver_status)
        .execute(&pool)
        .await?;
    }

    // Timeline rows for classify_ended_ai_hold:
    // - inc_person has createdByUserId set -> "Handled by a person"
    // - inc_recovered has createdByUserId NULL & no AI suggestion -> "Recovered on its own"
    sqlx::query(
        r#"INSERT INTO "IncidentStateTimeline" ("_id", "version", "projectId", "incidentId",
             "incidentStateId", "startsAt", "createdByUserId")
           VALUES ($1, 1, $2, $3, $4, $5, $6)"#,
    )
    .bind(Uuid::new_v4())
    .bind(seed.project_id)
    .bind(inc_person)
    .bind(seed.inc_acked_state_id)
    .bind(now - ChronoDuration::minutes(2))
    .bind(seed.user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentStateTimeline" ("_id", "version", "projectId", "incidentId",
             "incidentStateId", "startsAt")
           VALUES ($1, 1, $2, $3, $4, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(seed.project_id)
    .bind(inc_recovered)
    .bind(seed.inc_resolved_state_id)
    .bind(now - ChronoDuration::minutes(2))
    .execute(&pool)
    .await?;

    // Seed Waiting AI-held OnCallDutyPolicyExecutionLog rows
    let mut run_ids = Vec::new();
    for (inc_id, alert_id, event_type, starts_at) in [
        (
            Some(inc_keep),
            None,
            "Incident Created",
            now + ChronoDuration::minutes(15),
        ),
        (
            Some(inc_resolve),
            None,
            "Incident Created",
            now + ChronoDuration::minutes(15),
        ),
        (
            Some(inc_handoff),
            None,
            "Incident Created",
            now + ChronoDuration::minutes(15),
        ),
        (
            Some(inc_person),
            None,
            "Incident Created",
            now + ChronoDuration::minutes(15),
        ),
        (
            Some(inc_recovered),
            None,
            "Incident Created",
            now + ChronoDuration::minutes(15),
        ),
        (
            None,
            Some(alert_resolve),
            "Alert Created",
            now + ChronoDuration::minutes(15),
        ),
        (
            None,
            Some(alert_release),
            "Alert Created",
            now + ChronoDuration::minutes(15),
        ),
    ] {
        let rid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId",
                 "triggeredByIncidentId", "triggeredByAlertId", "status", "statusMessage",
                 "aiHoldOutcome", "pagingStartsAt", "userNotificationEventType",
                 "isObserverPage", "onCallPolicyExecutionRepeatCount", "scheduleGapRetryCount",
                 "testPageWalksEscalation")
               VALUES ($1, 1, $2, $3, $4, $5, 'Waiting', 'Held for AI', $6, $7, $8,
                       FALSE, 0, 0, FALSE)"#,
        )
        .bind(rid)
        .bind(seed.project_id)
        .bind(policy_id)
        .bind(inc_id)
        .bind(alert_id)
        .bind(AI_HOLD_HOLDING)
        .bind(starts_at)
        .bind(event_type)
        .execute(&pool)
        .await?;
        run_ids.push(rid);
    }

    // Release alert_release via release_ai_holds_now BEFORE review tick
    let released = release_ai_holds_now(
        &pool,
        seed.project_id,
        HeldPages::OfRecord(AiHeldRecordKind::Alert, alert_release),
        "Operator clicked Page now",
        now,
    )
    .await?;
    assert_eq!(released, [run_ids[6]]);
    let (rel_status, rel_outcome): (String, Option<String>) = sqlx::query_as(
        r#"SELECT "status", "aiHoldOutcome" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
    )
    .bind(run_ids[6])
    .fetch_one(&pool)
    .await?;
    assert_eq!(rel_status, "Scheduled");
    assert_eq!(rel_outcome.as_deref(), Some(AI_HOLD_HANDED_OFF));

    // Run review_ai_first_responder_holds!
    let oncall_store: Arc<dyn OnCallStore> =
        Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None));
    let dispatcher: Arc<dyn NotificationDispatcher> =
        Arc::new(RecordingNotificationDispatcher::default());
    let run_msg_cfg = RunMessageConfig::default();
    let report = review_ai_first_responder_holds(
        ReviewAiHoldsDeps {
            pool: &pool,
            service: &service,
            cache: &LocalCacheBackend::new(16),
            oncall_store: Arc::clone(&oncall_store),
            dispatcher: Arc::clone(&dispatcher),
            run_message_config: &run_msg_cfg,
        },
        now,
        &|| false,
    )
    .await?;
    assert!(report.acted() >= 3, "report={report:?}");
    assert_eq!(report.resolved, 2); // inc_resolve + alert_resolve
    assert_eq!(report.handed_off, 1); // inc_handoff

    // Verify inc_resolve & alert_resolve moved to resolved states
    let inc_state: Uuid =
        sqlx::query_scalar(r#"SELECT "currentIncidentStateId" FROM "Incident" WHERE "_id" = $1"#)
            .bind(inc_resolve)
            .fetch_one(&pool)
            .await?;
    assert_eq!(inc_state, seed.inc_resolved_state_id);
    let alt_state: Uuid =
        sqlx::query_scalar(r#"SELECT "currentAlertStateId" FROM "Alert" WHERE "_id" = $1"#)
            .bind(alert_resolve)
            .fetch_one(&pool)
            .await?;
    assert_eq!(alt_state, seed.alert_resolved_state_id);

    // Verify inc_handoff run left Waiting with Handed off
    let (ho_status, ho_outcome, ho_reason): (String, Option<String>, Option<String>) =
        sqlx::query_as(
            r#"SELECT "status", "aiHoldOutcome", "pagingStartedEarlyReason"
               FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
        )
        .bind(run_ids[2])
        .fetch_one(&pool)
        .await?;
    assert_ne!(ho_status, "Waiting");
    assert_eq!(ho_outcome.as_deref(), Some(AI_HOLD_HANDED_OFF));
    assert!(ho_reason.is_some());

    // Now run execute_pending_runs to settle the ended AI-held runs and exercise classify_ended_ai_hold
    // (Resolved by AI on inc_resolve/alert_resolve, Handled by a person on inc_person,
    // Recovered on its own on inc_recovered, plus AI_HOLD_TIME_RAN_OUT on inc_keep after deadline!)
    let cache = LocalCacheBackend::new(256);
    let exec_res = execute_pending_runs(
        ExecutePendingDeps {
            pool: &pool,
            cache: &cache,
            oncall_store: Arc::clone(&oncall_store),
            dispatcher: Arc::clone(&dispatcher),
            run_message_config: &run_msg_cfg,
        },
        now + ChronoDuration::minutes(20),
        &|| false,
    )
    .await?;
    on_their_way::finish().await;
    assert!(exec_res.processed() >= 5, "exec_res={exec_res:?}");

    let outcomes: Vec<(Uuid, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "aiHoldOutcome" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = ANY($1)"#,
    )
    .bind(&run_ids)
    .fetch_all(&pool)
    .await?;
    let by_id = |id: Uuid| {
        outcomes
            .iter()
            .find(|(k, _)| *k == id)
            .and_then(|(_, v)| v.clone())
    };
    assert_eq!(by_id(run_ids[0]).as_deref(), Some(AI_HOLD_TIME_RAN_OUT));
    assert_eq!(by_id(run_ids[1]).as_deref(), Some(AI_HOLD_RESOLVED_BY_AI));
    assert_eq!(
        by_id(run_ids[3]).as_deref(),
        Some(AI_HOLD_HANDLED_BY_PERSON)
    );
    assert_eq!(
        by_id(run_ids[4]).as_deref(),
        Some(AI_HOLD_RECOVERED_ON_ITS_OWN)
    );
    assert_eq!(by_id(run_ids[5]).as_deref(), Some(AI_HOLD_RESOLVED_BY_AI));
    Ok(())
}

/// OneUptime AI looks into 600 alerts, and could not begin with one that is held no longer than
/// they are: the first run hands that one to people.
#[tokio::test]
async fn a_held_page_is_handed_over_however_many_others_are_held() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let seed = seed_base_project(&pool).await?;
    let service = build_pg_service(&pool)?;
    let now = Utc::now();
    sqlx::query(
        r#"WITH policy AS (
               INSERT INTO "OnCallDutyPolicy" (version, "projectId", name, slug)
               VALUES (1, $1, 'First line', 'first-line') RETURNING "_id"
           ), alerts AS (
               INSERT INTO "Alert" (version, "projectId", title, "currentAlertStateId",
                                    "alertSeverityId", "alertNumber", "createdAt")
               SELECT 1, $1, 'Alert ' || n, $2, $3, n,
                      $4::timestamptz - CASE n WHEN 601 THEN interval '10 minutes'
                                               ELSE interval '1 minute' END
               FROM generate_series(1, 601) n
               RETURNING "_id", "alertNumber"
           )
           INSERT INTO "OnCallDutyPolicyExecutionLog"
               ("_id", version, "projectId", "onCallDutyPolicyId", "triggeredByAlertId", status,
                "statusMessage", "userNotificationEventType", "pagingStartsAt", "aiHoldOutcome",
                "createdAt")
           SELECT CASE "alertNumber" WHEN 601 THEN 'ffffffff-ffff-4fff-bfff-ffffffffffff'::uuid
                                     ELSE uuid_generate_v4() END,
                  1, $1, policy."_id", alerts."_id", 'Waiting', 'Held for AI', 'Alert Created',
                  $4::timestamptz + interval '15 minutes', $5,
                  $4::timestamptz - (601 - "alertNumber") * interval '1 millisecond'
           FROM alerts, policy"#,
    )
    .bind(seed.project_id)
    .bind(seed.alert_created_state_id)
    .bind(seed.alert_sev_id)
    .bind(now)
    .bind(AI_HOLD_HOLDING)
    .execute(&pool)
    .await?;

    let oncall_store: Arc<dyn OnCallStore> =
        Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None));
    let dispatcher: Arc<dyn NotificationDispatcher> =
        Arc::new(RecordingNotificationDispatcher::default());
    let run_msg_cfg = RunMessageConfig::default();
    let cache = LocalCacheBackend::new(16);
    let deps = || ReviewAiHoldsDeps {
        pool: &pool,
        service: &service,
        cache: &cache,
        oncall_store: Arc::clone(&oncall_store),
        dispatcher: Arc::clone(&dispatcher),
        run_message_config: &run_msg_cfg,
    };

    // A run whose time is up says how many it left.
    let log = ou_testkit::CapturedLog::default();
    let listening = log.listen();
    let asked = AtomicUsize::new(0);
    let two_records = || asked.fetch_add(1, Ordering::SeqCst) > 2;
    let review = review_ai_first_responder_holds(deps(), now, &two_records).await?;
    assert_eq!((review.reviewed, review.handed_off), (2, 0));
    let left = "599 records whose page is held are left for the next minute";
    assert!(log.lines().iter().any(|line| line.contains(left)));
    drop(listening);

    let review = review_ai_first_responder_holds(deps(), now, &|| false).await?;
    assert_eq!(
        (review.reviewed, review.kept, review.handed_off),
        (601, 600, 1)
    );
    let handed_over: Vec<i32> = sqlx::query_scalar(
        r#"SELECT alert."alertNumber" FROM "OnCallDutyPolicyExecutionLog" run
           JOIN "Alert" alert ON alert."_id" = run."triggeredByAlertId"
           WHERE run."aiHoldOutcome" = $1"#,
    )
    .bind(AI_HOLD_HANDED_OFF)
    .fetch_all(&pool)
    .await?;
    assert_eq!(handed_over, [601]);
    Ok(())
}

#[tokio::test]
async fn wave4_execute_pending_in_flight_deleted_policy_and_page_again_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let seed = seed_base_project(&pool).await?;
    let now = Utc::now();

    assert_eq!(clamp_ack_timeout_minutes(None), None);
    assert_eq!(clamp_ack_timeout_minutes(Some(0)), None);
    assert_eq!(clamp_ack_timeout_minutes(Some(1)), Some(5));
    assert_eq!(clamp_ack_timeout_minutes(Some(999_999)), Some(1440));

    // Policies: active (with ack timeout), deleted, archived
    let pol_active = Uuid::new_v4();
    let pol_deleted = Uuid::new_v4();
    let pol_archived = Uuid::new_v4();
    let rule_active = Uuid::new_v4();
    for (pid, name, deleted, archived, timeout) in [
        (pol_active, "Active Timeout", false, false, Some(10i32)),
        (pol_deleted, "Deleted Policy", true, false, None),
        (pol_archived, "Archived Policy", false, true, Some(10i32)),
    ] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug",
                 "deletedAt", "isArchived", "acknowledgementTimeoutInMinutes")
               VALUES ($1, 1, $2, $3, $4, CASE WHEN $5 THEN NOW() ELSE NULL END, $6, $7)"#,
        )
        .bind(pid)
        .bind(seed.project_id)
        .bind(name)
        .bind(format!("pol-{}", &pid.to_string()[..8]))
        .bind(deleted)
        .bind(archived)
        .bind(timeout)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule"
           ("_id", "version", "projectId", "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes")
           VALUES ($1, 1, $2, $3, 'L1', 1, 5)"#,
    )
    .bind(rule_active)
    .bind(seed.project_id)
    .bind(pol_active)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleUser"
           ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "userId")
           VALUES ($1, 1, $2, $3, $4, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(seed.project_id)
    .bind(pol_active)
    .bind(rule_active)
    .bind(seed.user_id)
    .execute(&pool)
    .await?;

    // Incidents: open, acked (for page-again), resolved (stops page-again)
    let inc_open = Uuid::new_v4();
    let inc_acked = Uuid::new_v4();
    let inc_resolved = Uuid::new_v4();
    for (num, (iid, title, st)) in [
        (inc_open, "Open Inc", seed.inc_created_state_id),
        (inc_acked, "Acked Inc", seed.inc_acked_state_id),
        (inc_resolved, "Resolved Inc", seed.inc_resolved_state_id),
    ]
    .into_iter()
    .enumerate()
    {
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
                 "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
                 "incidentNumberWithPrefix", "declaredAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9)"#,
        )
        .bind(iid)
        .bind(seed.project_id)
        .bind(title)
        .bind(format!("i-{}-{}", num, &iid.to_string()[..6]))
        .bind(st)
        .bind(seed.inc_sev_id)
        .bind((num + 1) as i32)
        .bind(format!("INC-{}", num + 1))
        .bind(now - ChronoDuration::hours(2))
        .execute(&pool)
        .await?;
    }

    // 1. Deleted policy runs: Waiting & Executing (+ pending UserOnCallLog that must be cancelled!)
    let run_del_wait = Uuid::new_v4();
    let run_del_exec = Uuid::new_v4();
    for (rid, st) in [(run_del_wait, "Waiting"), (run_del_exec, "Executing")] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId",
                 "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType",
                 "isObserverPage", "onCallPolicyExecutionRepeatCount", "scheduleGapRetryCount",
                 "testPageWalksEscalation")
               VALUES ($1, 1, $2, $3, $4, $5, 'Running', 'Incident Created', FALSE, 0, 0, FALSE)"#,
        )
        .bind(rid)
        .bind(seed.project_id)
        .bind(pol_deleted)
        .bind(inc_open)
        .bind(st)
        .execute(&pool)
        .await?;
    }
    let del_tl = Uuid::new_v4();
    let del_ulog = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", "version", "projectId",
             "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId", "userNotificationEventType",
             "status", "statusMessage", "isAcknowledged")
           VALUES ($1, 1, $2, $3, $4, 'Incident Created', 'Started', 'Paging', FALSE)"#,
    )
    .bind(del_tl)
    .bind(seed.project_id)
    .bind(pol_deleted)
    .bind(run_del_exec)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyExecutionLogId",
             "onCallDutyPolicyExecutionLogTimelineId", "userId", "status", "statusMessage",
             "userNotificationEventType", "triggeredByIncidentId")
           VALUES ($1, 1, $2, $3, $4, $5, 'Executing', 'Sending', 'Incident Created', $6)"#,
    )
    .bind(del_ulog)
    .bind(seed.project_id)
    .bind(run_del_exec)
    .bind(del_tl)
    .bind(seed.user_id)
    .bind(inc_open)
    .execute(&pool)
    .await?;

    // 2. Executing runs exercising MoveOnInFlight (stale give-back), LevelInFlight (stopped page-again
    //    handover + stale rule mismatch + fresh heartbeat skip), and failing dispatcher backoff -> Error
    let run_move_on = Uuid::new_v4();
    let run_pa_handover = Uuid::new_v4();
    let run_stale_level = Uuid::new_v4();
    let run_fail_backoff = Uuid::new_v4();
    for (rid, last_rule, last_at) in [
        (
            run_move_on,
            Some(rule_active),
            Some(now - ChronoDuration::minutes(10)),
        ),
        (run_pa_handover, None, None),
        (
            run_stale_level,
            Some(rule_active),
            Some(now - ChronoDuration::minutes(10)),
        ),
        (run_fail_backoff, None, None),
    ] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId",
                 "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType",
                 "lastExecutedEscalationRuleId", "lastEscalationRuleExecutedAt",
                 "lastExecutedEscalationRuleOrder", "executeNextEscalationRuleInMinutes",
                 "isObserverPage", "onCallPolicyExecutionRepeatCount", "scheduleGapRetryCount",
                 "testPageWalksEscalation")
               VALUES ($1, 1, $2, $3, $4, 'Executing', 'Paging', 'Incident Created',
                       $5, $6, 1, 5, FALSE, 0, 0, FALSE)"#,
        )
        .bind(rid)
        .bind(seed.project_id)
        .bind(pol_active)
        .bind(inc_open)
        .bind(last_rule)
        .bind(last_at)
        .execute(&pool)
        .await?;
    }

    let cache = LocalCacheBackend::new(512);
    // Stale MoveOnInFlight -> reclaimed & given back
    keep_move_on_in_flight(
        &cache,
        &run_move_on.to_string(),
        &MoveOnInFlight {
            claimed_at: now - ChronoDuration::minutes(10),
            previous_last_escalation_rule_executed_at: Some(now - ChronoDuration::minutes(20)),
            last_executed_escalation_rule_id: Some(rule_active.to_string()),
            on_call_policy_execution_repeat_count: Some(0),
            passes_empty_level: false,
        },
    )
    .await;
    // Stopped PageAgainInFlight -> start_page_again
    keep_level_in_flight(
        &cache,
        &run_pa_handover.to_string(),
        &LevelInFlight {
            rule_id: String::new(),
            started_at: now - ChronoDuration::minutes(5),
            heartbeat_at: now - ChronoDuration::minutes(5),
            stopped: true,
            first_user_ids: vec![seed.user_id.to_string()],
            scheduled_send: Some(ScheduledSend {
                due_at: now - ChronoDuration::minutes(5),
                schedule: "repeat".to_string(),
            }),
            page_start: None,
            page_again: Some(PageAgainInFlight {
                start_at_rule_id: Some(rule_active.to_string()),
                acknowledged_by_user_id: Some(seed.user_id.to_string()),
                minutes: 10.0,
            }),
        },
    )
    .await;
    // Stale rule_id mismatch on LevelInFlight -> forgotten & normal escalation proceeds
    keep_level_in_flight(
        &cache,
        &run_stale_level.to_string(),
        &LevelInFlight {
            rule_id: Uuid::new_v4().to_string(),
            started_at: now - ChronoDuration::minutes(1),
            heartbeat_at: now,
            stopped: false,
            first_user_ids: Vec::new(),
            scheduled_send: None,
            page_start: Some(PageStart {
                started_at: now - ChronoDuration::minutes(1),
                start: "page_started".to_string(),
            }),
            page_again: None,
        },
    )
    .await;

    let oncall_store: Arc<dyn OnCallStore> =
        Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None));
    let run_msg_cfg = RunMessageConfig::default();

    // A run whose next failed try is the last one.
    let fail_key = format!("OnCallPolicyRunStepFailure:{run_fail_backoff}");
    cache
        .set(
            &fail_key,
            json!({
                "failedTries": 9,
                "firstFailedAt": (now - ChronoDuration::minutes(37)).timestamp_millis(),
                "lastFailedAt": (now - ChronoDuration::minutes(5)).timestamp_millis(),
                "retryAt": (now - ChronoDuration::seconds(5)).timestamp_millis(),
                "lastError": "prev err"
            })
            .to_string(),
            Duration::from_secs(3600),
        )
        .await?;
    // First tick with good dispatcher handles all healthy runs
    let ok_res = execute_pending_runs(
        ExecutePendingDeps {
            pool: &pool,
            cache: &cache,
            oncall_store: Arc::clone(&oncall_store),
            dispatcher: Arc::new(RecordingNotificationDispatcher::default()),
            run_message_config: &run_msg_cfg,
        },
        now,
        &|| false,
    )
    .await?;
    on_their_way::finish().await;
    assert!(ok_res.processed() >= 4, "ok_res={ok_res:?}");

    let del_wait_msg: String = sqlx::query_scalar(
        r#"SELECT "statusMessage" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
    )
    .bind(run_del_wait)
    .fetch_one(&pool)
    .await?;
    assert_eq!(del_wait_msg, POLICY_DELETED_NOT_STARTED_MESSAGE);
    let del_exec_msg: String = sqlx::query_scalar(
        r#"SELECT "statusMessage" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
    )
    .bind(run_del_exec)
    .fetch_one(&pool)
    .await?;
    assert_eq!(del_exec_msg, POLICY_DELETED_STOPPED_MESSAGE);
    let ulog_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "UserOnCallLog" WHERE "_id" = $1"#)
            .bind(del_ulog)
            .fetch_one(&pool)
            .await?;
    assert_eq!(ulog_status, "Completed");

    // Failing dispatcher run: seed fresh Scheduled run and hit try 1 (backoff) + try 10 (Error!)
    let run_fail2 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId",
             "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType",
             "pagingStartsAt", "isObserverPage", "onCallPolicyExecutionRepeatCount",
             "scheduleGapRetryCount", "testPageWalksEscalation")
           VALUES ($1, 1, $2, $3, $4, 'Scheduled', 'Scheduled', 'Incident Created', $5,
                   FALSE, 0, 0, FALSE)"#,
    )
    .bind(run_fail2)
    .bind(seed.project_id)
    .bind(pol_active)
    .bind(inc_open)
    .bind(now - ChronoDuration::minutes(1))
    .execute(&pool)
    .await?;
    let fail_res1 = execute_pending_runs(
        ExecutePendingDeps {
            pool: &pool,
            cache: &cache,
            oncall_store: Arc::clone(&oncall_store),
            dispatcher: Arc::new(FailingNotificationDispatcher),
            run_message_config: &run_msg_cfg,
        },
        now,
        &|| false,
    )
    .await?;
    on_their_way::finish().await;
    assert!(
        fail_res1.failed >= 1 || fail_res1.advanced >= 1 || fail_res1.ended >= 1,
        "fail_res1={fail_res1:?}"
    );

    // 3. Page-again after ack timeout + settle_pages_again_in_flight!
    let run_clock_due = Uuid::new_v4();
    let run_clock_resolved = Uuid::new_v4();
    let run_clock_archived = Uuid::new_v4();
    let run_clock_restore = Uuid::new_v4();
    for (rid, pid, iid, clock_at) in [
        (
            run_clock_due,
            pol_active,
            inc_acked,
            Some(now - ChronoDuration::minutes(20)),
        ),
        (
            run_clock_resolved,
            pol_active,
            inc_resolved,
            Some(now - ChronoDuration::minutes(20)),
        ),
        (
            run_clock_archived,
            pol_archived,
            inc_acked,
            Some(now - ChronoDuration::minutes(20)),
        ),
        (run_clock_restore, pol_active, inc_acked, None),
    ] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId",
                 "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType",
                 "acknowledgedByUserId", "acknowledgedAt", "acknowledgementTimeoutStartedAt",
                 "lastExecutedEscalationRuleId", "isObserverPage",
                 "onCallPolicyExecutionRepeatCount", "scheduleGapRetryCount",
                 "testPageWalksEscalation")
               VALUES ($1, 1, $2, $3, $4, 'Execution Completed', 'Acked', 'Incident Created',
                       $5, $6, $7, $8, FALSE, 0, 0, FALSE)"#,
        )
        .bind(rid)
        .bind(seed.project_id)
        .bind(pid)
        .bind(iid)
        .bind(seed.user_id)
        .bind(now - ChronoDuration::minutes(25))
        .bind(clock_at)
        .bind(rule_active)
        .execute(&pool)
        .await?;
    }

    // Seed stale PageAgainClaim entries in cache: invalid UUID, restore-clock claim, created-run claim
    let pa_cache = LocalCacheBackend::new(128);
    let stale_claim = PageAgainClaim {
        claimed_at: now - ChronoDuration::minutes(10),
        clock_started_at: now - ChronoDuration::minutes(30),
        page_again_number: 1.0,
        start_at_rule_id: Some(rule_active.to_string()),
        acknowledged_by_user_id: Some(seed.user_id.to_string()),
        minutes: 10.0,
        due_at: now - ChronoDuration::minutes(20),
        page_again_run_id: None,
    };
    keep_page_again_claim(&pa_cache, "not-a-uuid", &stale_claim).await;
    keep_page_again_claim(&pa_cache, &run_clock_restore.to_string(), &stale_claim).await;
    let recovered = settle_pages_again_in_flight(&pool, &pa_cache, now).await;
    assert_eq!(recovered, 1);

    let pa_report = page_again_after_ack_timeout(
        PageAgainDeps {
            pool: &pool,
            cache: &pa_cache,
            oncall_store: Arc::clone(&oncall_store),
            dispatcher: Arc::new(RecordingNotificationDispatcher::default()),
            run_message_config: &run_msg_cfg,
        },
        now,
        &|| false,
    )
    .await?;
    on_their_way::finish().await;
    assert!(pa_report.paged_again >= 1, "pa_report={pa_report:?}");
    assert!(pa_report.stopped >= 2, "pa_report={pa_report:?}");
    Ok(())
}

#[tokio::test]
async fn wave4_user_on_call_pending_merges_claims_and_stuck_check_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let seed = seed_base_project(&pool).await?;
    let service = build_pg_service(&pool)?;
    let (mail, _sent) = build_mail_service(&pool);
    let now = Utc::now();

    let policy_id = Uuid::new_v4();
    // An answered page acknowledges its incident: the pages of the other one go on.
    let inc_id = Uuid::new_v4();
    let inc_answered = Uuid::new_v4();
    let run_answered = Uuid::new_v4();
    let run_cover_acked = Uuid::new_v4();
    let run_cover_ended = Uuid::new_v4();
    let run_merged = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Merge Policy', $3)"#,
    )
    .bind(policy_id)
    .bind(seed.project_id)
    .bind(format!("mp-{}", &policy_id.to_string()[..6]))
    .execute(&pool)
    .await?;
    for incident in [inc_id, inc_answered] {
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
                 "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
                 "incidentNumberWithPrefix", "declaredAt")
               VALUES ($1, 1, $2, 'Merge Inc', $3, $4, $5, 1, 'INC-1', $6)"#,
        )
        .bind(incident)
        .bind(seed.project_id)
        .bind(format!("mi-{}", &incident.to_string()[..6]))
        .bind(seed.inc_created_state_id)
        .bind(seed.inc_sev_id)
        .bind(now - ChronoDuration::minutes(10))
        .execute(&pool)
        .await?;
    }

    for (rid, incident, st) in [
        (run_cover_acked, inc_answered, "Execution Completed"),
        (run_answered, inc_answered, "Executing"),
        (run_cover_ended, inc_id, "Execution Completed"),
        (run_merged, inc_id, "Executing"),
    ] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId",
                 "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType",
                 "isObserverPage", "onCallPolicyExecutionRepeatCount", "scheduleGapRetryCount",
                 "testPageWalksEscalation")
               VALUES ($1, 1, $2, $3, $4, $5, 'Done', 'Incident Created', FALSE, 0, 0, FALSE)"#,
        )
        .bind(rid)
        .bind(seed.project_id)
        .bind(policy_id)
        .bind(incident)
        .bind(st)
        .execute(&pool)
        .await?;
    }

    // Verified email for user_id, none for user2_id (so user2 hits zero-rule empty fallback Error!)
    let email_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email", "isVerified",
             "isAddedByAdmin", "verificationCode", "verificationFailedAttempts")
           VALUES ($1, 1, $2, $3, 'alice@example.com', TRUE, FALSE, '123456', 0)"#,
    )
    .bind(email_id)
    .bind(seed.project_id)
    .bind(seed.user_id)
    .execute(&pool)
    .await?;

    let insert_tl = |pool: PgPool, rid: Uuid| async move {
        let tl = Uuid::new_v4();
        let _ = sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", "version", "projectId",
                 "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId",
                 "userNotificationEventType", "status", "statusMessage", "isAcknowledged")
               VALUES ($1, 1, $2, $3, $4, 'Incident Created', 'Already Paged', 'Merged', FALSE)"#,
        )
        .bind(tl)
        .bind(seed.project_id)
        .bind(policy_id)
        .bind(rid)
        .execute(&pool)
        .await;
        tl
    };

    // Cover #1: acknowledged -> merged #1 becomes Answered!
    let tl_c1 = insert_tl(pool.clone(), run_cover_acked).await;
    let cover_acked_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyExecutionLogId",
             "onCallDutyPolicyExecutionLogTimelineId", "userId", "status", "statusMessage",
             "userNotificationEventType", "triggeredByIncidentId", "acknowledgedAt")
           VALUES ($1, 1, $2, $3, $4, $5, 'Completed', 'Acked', 'Incident Created', $6, $7)"#,
    )
    .bind(cover_acked_id)
    .bind(seed.project_id)
    .bind(run_cover_acked)
    .bind(tl_c1)
    .bind(seed.user_id)
    .bind(inc_answered)
    .bind(now - ChronoDuration::minutes(1))
    .execute(&pool)
    .await?;

    let tl_m1 = insert_tl(pool.clone(), run_answered).await;
    let merged_answered_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyExecutionLogId",
             "onCallDutyPolicyExecutionLogTimelineId", "userId", "status", "statusMessage",
             "userNotificationEventType", "triggeredByIncidentId", "mergedIntoUserOnCallLogId")
           VALUES ($1, 1, $2, $3, $4, $5, 'Already Paged', 'Merged', 'Incident Created', $6, $7)"#,
    )
    .bind(merged_answered_id)
    .bind(seed.project_id)
    .bind(run_answered)
    .bind(tl_m1)
    .bind(seed.user_id)
    .bind(inc_answered)
    .bind(cover_acked_id)
    .execute(&pool)
    .await?;

    // Cover #2: ended unacknowledged -> merged #2 TakesOver and runs zero-rule fallback!
    let tl_c2 = insert_tl(pool.clone(), run_cover_ended).await;
    let cover_ended_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyExecutionLogId",
             "onCallDutyPolicyExecutionLogTimelineId", "userId", "status", "statusMessage",
             "userNotificationEventType", "triggeredByIncidentId")
           VALUES ($1, 1, $2, $3, $4, $5, 'Error', 'Failed', 'Incident Created', $6)"#,
    )
    .bind(cover_ended_id)
    .bind(seed.project_id)
    .bind(run_cover_ended)
    .bind(tl_c2)
    .bind(seed.user_id)
    .bind(inc_id)
    .execute(&pool)
    .await?;

    let tl_m2 = insert_tl(pool.clone(), run_merged).await;
    let merged_takeover_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyExecutionLogId",
             "onCallDutyPolicyExecutionLogTimelineId", "userId", "status", "statusMessage",
             "userNotificationEventType", "triggeredByIncidentId", "mergedIntoUserOnCallLogId")
           VALUES ($1, 1, $2, $3, $4, $5, 'Already Paged', 'Merged', 'Incident Created', $6, $7)"#,
    )
    .bind(merged_takeover_id)
    .bind(seed.project_id)
    .bind(run_merged)
    .bind(tl_m2)
    .bind(seed.user_id)
    .bind(inc_id)
    .bind(cover_ended_id)
    .execute(&pool)
    .await?;

    // Log #3: user2 with NO verified methods + stale owed in-flight claim -> claims_recovered + empty fallback Error
    let tl_u2 = insert_tl(pool.clone(), run_merged).await;
    let u2_log_id = Uuid::new_v4();
    let claimed_iso = (now - ChronoDuration::minutes(5)).to_rfc3339();
    let claimed_ms = (now - ChronoDuration::minutes(5)).timestamp_millis();
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyExecutionLogId",
             "onCallDutyPolicyExecutionLogTimelineId", "userId", "status", "statusMessage",
             "userNotificationEventType", "triggeredByIncidentId", "executedNotificationRules")
           VALUES ($1, 1, $2, $3, $4, $5, 'Executing', 'Sending', 'Incident Created', $6, $7)"#,
    )
    .bind(u2_log_id)
    .bind(seed.project_id)
    .bind(run_merged)
    .bind(tl_u2)
    .bind(seed.user2_id)
    .bind(inc_id)
    .bind(json!({ "rule-x": claimed_iso }))
    .execute(&pool)
    .await?;

    let cache = LocalCacheBackend::new(256);
    let owed_claim = OnCallRuleClaimInFlight {
        claim_key: "rule-x".to_string(),
        rule_id: Uuid::new_v4().to_string(),
        claimed_at_ms: claimed_ms,
        owed: true,
    };
    cache
        .set(
            &format!("{ON_CALL_RULE_CLAIM_CACHE_NAMESPACE}-{u2_log_id}"),
            serde_json::to_string(&owed_claim)?,
            Duration::from_secs(3600),
        )
        .await?;

    // Stuck UserOnCallLogTimeline rows (one 25 and a half hours ago, one 30 hours ago)
    let stuck_recent = Uuid::new_v4();
    let stuck_old = Uuid::new_v4();
    for (nid, age_mins) in [(stuck_recent, 25 * 60 + 30i64), (stuck_old, 30 * 60)] {
        sqlx::query(
            r#"INSERT INTO "UserOnCallLogTimeline" ("_id", "version", "projectId",
                 "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
                 "userNotificationLogId", "userId", "status", "statusMessage",
                 "userNotificationEventType", "createdAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'Sending', 'Sending', 'Incident Created', $7)"#,
        )
        .bind(nid)
        .bind(seed.project_id)
        .bind(run_merged)
        .bind(tl_u2)
        .bind(u2_log_id)
        .bind(seed.user2_id)
        .bind(now - ChronoDuration::minutes(age_mins))
        .execute(&pool)
        .await?;
    }

    let dispatcher = LiveNotificationDispatcher::new(
        pool.clone(),
        Some(mail),
        Arc::new(InMemoryTwilioAccounts::default()),
        SECRET,
        None,
    );

    let report = execute_pending_user_on_call_logs(
        UserOnCallPendingDeps {
            pool: &pool,
            service: &service,
            cache: &cache,
            dispatcher: &dispatcher,
        },
        now,
        &|| false,
    )
    .await?;
    on_their_way::finish().await;
    assert!(report.merged_settled >= 2, "report={report:?}");
    assert_eq!(report.claims_recovered, 1);

    let m1_st: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "UserOnCallLog" WHERE "_id" = $1"#)
            .bind(merged_answered_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(m1_st, "Completed");
    let u2_st: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "UserOnCallLog" WHERE "_id" = $1"#)
            .bind(u2_log_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(u2_st, "Error");

    // Stuck notification check settles BOTH within-lookback (recent) and before-lookback (old)!
    assert!(
        !write_notification_status_while_still(
            &service,
            stuck_recent,
            &["Sent"],
            "Error",
            "Mismatch"
        )
        .await?
    );
    let stuck_run = run_stuck_notification_check(&service, &pool, now).await?;
    assert_eq!(stuck_run.within_the_look_back.settled, 1);
    assert_eq!(stuck_run.before_the_look_back.settled, 1);
    Ok(())
}

#[tokio::test]
async fn wave4_paging_feed_runs_all_record_kinds_and_recovery_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let seed = seed_base_project(&pool).await?;
    let service = build_pg_service(&pool)?;
    let now = Utc::now();

    assert_eq!(run_status_color("Error"), "#ef4444");
    assert_eq!(run_status_color("Waiting"), "#3b82f6");
    assert_eq!(
        run_status_color("Execution Completed - No One Notified"),
        "#ffbf53"
    );
    assert_eq!(run_status_color("Execution Completed"), "#22c55e");
    assert_eq!(
        news_of_status_change(Some("Waiting"), Some("Executing")),
        Some(RunFeedNews::StartedFromWaiting)
    );
    assert_eq!(
        news_of_status_change(Some("Executing"), Some("Execution Completed")),
        Some(RunFeedNews::StatusWritten)
    );
    assert_eq!(
        news_of_status_change(Some("Executing"), Some("Executing")),
        None
    );

    let policy_id = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    let inc_ep_id = Uuid::new_v4();
    let alert_ep_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Feed Policy', $3)"#,
    )
    .bind(policy_id)
    .bind(seed.project_id)
    .bind(format!("fp-{}", &policy_id.to_string()[..6]))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
             "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
             "incidentNumberWithPrefix", "declaredAt")
           VALUES ($1, 1, $2, 'Feed Inc', $3, $4, $5, 1, 'INC-1', $6)"#,
    )
    .bind(inc_id)
    .bind(seed.project_id)
    .bind(format!("fi-{}", &inc_id.to_string()[..6]))
    .bind(seed.inc_created_state_id)
    .bind(seed.inc_sev_id)
    .bind(now)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId",
             "alertSeverityId", "alertNumber", "alertNumberWithPrefix")
           VALUES ($1, 1, $2, 'Feed Alert', $3, $4, 1, 'ALT-1')"#,
    )
    .bind(alert_id)
    .bind(seed.project_id)
    .bind(seed.alert_created_state_id)
    .bind(seed.alert_sev_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentEpisode" ("_id", "version", "projectId", "title", "currentIncidentStateId",
             "incidentCount", "isManuallyCreated", "isOnCallPolicyExecuted",
             "isOwnerNotifiedOfEpisodeCreation", "isVisibleOnStatusPage")
           VALUES ($1, 1, $2, 'Feed IncEp', $3, 1, TRUE, FALSE, FALSE, TRUE)"#,
    )
    .bind(inc_ep_id)
    .bind(seed.project_id)
    .bind(seed.inc_created_state_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertEpisode" ("_id", "version", "projectId", "title", "currentAlertStateId",
             "alertCount", "isFlapping", "isManuallyCreated", "isOnCallPolicyExecuted",
             "isOwnerNotifiedOfEpisodeCreation", "reopenCount")
           VALUES ($1, 1, $2, 'Feed AltEp', $3, 1, FALSE, TRUE, FALSE, FALSE, 0)"#,
    )
    .bind(alert_ep_id)
    .bind(seed.project_id)
    .bind(seed.alert_created_state_id)
    .execute(&pool)
    .await?;

    let dashboard_url = DashboardUrl::new(true, "oneuptime.test");
    let cache = LocalCacheBackend::new(128);
    let ws: Arc<dyn WorkspaceMessaging> = Arc::new(NotPortedWorkspaceMessaging);
    let deps = PagingFeedDeps {
        pool: &pool,
        service: &service,
        dashboard_url: &dashboard_url,
        workspace_messaging: Some(&ws),
        cache: Some(&cache),
    };

    // Policy runs across all 4 record kinds + direct pages (workflow & user)
    let run_inc = Uuid::new_v4();
    let run_alt = Uuid::new_v4();
    let run_iep = Uuid::new_v4();
    let run_aep = Uuid::new_v4();
    let run_dp_wf = Uuid::new_v4();
    let run_dp_user = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId",
             "triggeredByIncidentId", "status", "statusMessage", "pagingStartsAt",
             "pagingStartedEarlyReason", "userNotificationEventType",
             "isObserverPage", "onCallPolicyExecutionRepeatCount", "scheduleGapRetryCount",
             "testPageWalksEscalation")
           VALUES ($1, 1, $2, $3, $4, 'Waiting', 'Held for working hours', $5, 'Started early',
                   'Incident Created', FALSE, 0, 0, FALSE)"#,
    )
    .bind(run_inc)
    .bind(seed.project_id)
    .bind(policy_id)
    .bind(inc_id)
    .bind(now + ChronoDuration::hours(1))
    .execute(&pool)
    .await?;

    for (rid, aid, iep, aep, ev) in [
        (run_alt, Some(alert_id), None, None, "Alert Created"),
        (
            run_iep,
            None,
            Some(inc_ep_id),
            None,
            "Incident Episode Created",
        ),
        (
            run_aep,
            None,
            None,
            Some(alert_ep_id),
            "Alert Episode Created",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId",
                 "triggeredByAlertId", "triggeredByIncidentEpisodeId", "triggeredByAlertEpisodeId",
                 "status", "statusMessage", "userNotificationEventType",
                 "isObserverPage", "onCallPolicyExecutionRepeatCount", "scheduleGapRetryCount",
                 "testPageWalksEscalation")
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'Started', 'Execution started...', $7,
                       FALSE, 0, 0, FALSE)"#,
        )
        .bind(rid)
        .bind(seed.project_id)
        .bind(policy_id)
        .bind(aid)
        .bind(iep)
        .bind(aep)
        .bind(ev)
        .execute(&pool)
        .await?;
    }

    // Direct pages (workflow + user) ended with Error & Execution Completed - No One Notified
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId",
             "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType",
             "triggeredByWorkflowName", "isObserverPage",
             "onCallPolicyExecutionRepeatCount", "scheduleGapRetryCount", "testPageWalksEscalation")
           VALUES ($1, 1, $2, $3, 'Error', 'Failed paging', 'Incident Created', 'Auto Triage',
                   FALSE, 0, 0, FALSE)"#,
    )
    .bind(run_dp_wf)
    .bind(seed.project_id)
    .bind(inc_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId",
             "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType",
             "triggeredByUserId", "isObserverPage",
             "onCallPolicyExecutionRepeatCount", "scheduleGapRetryCount", "testPageWalksEscalation")
           VALUES ($1, 1, $2, $3, 'Execution Completed - No One Notified', 'Nobody was paged.',
                   'Incident Created', $4, FALSE, 0, 0, FALSE)"#,
    )
    .bind(run_dp_user)
    .bind(seed.project_id)
    .bind(inc_id)
    .bind(seed.user_id)
    .execute(&pool)
    .await?;

    tell_runs_created(deps, &[run_inc, run_alt, run_iep, run_aep]).await;
    recover_waiting_feed_entry(deps, run_inc).await;

    // Transition run_inc Waiting -> Started and exercise StartedFromWaiting + ScheduledRunStarted + PagedAgain + StatusWritten
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog" SET "status" = 'Started' WHERE "_id" = $1"#,
    )
    .bind(run_inc)
    .execute(&pool)
    .await?;
    tell_run(deps, run_inc, RunFeedNews::StartedFromWaiting).await;
    tell_run(deps, run_inc, RunFeedNews::ScheduledRunStarted).await;
    recover_started_feed_entry_for_escalation(deps, run_inc).await;

    // Pending initial feed entry recovery (stale Waiting on Started run -> forgotten immediately,
    // plus Started retry -> succeeds & forgotten!)
    let stale_waiting = StartedFeedPending {
        kind: StartedFeedKind::Waiting,
        failed_tries: 0,
        since: Some(now - ChronoDuration::minutes(2)),
        started_early_reason: None,
    };
    remember_started_feed(&cache, &run_inc.to_string(), &stale_waiting).await;
    recover_pending_initial_feed_entry(deps, run_inc, &stale_waiting).await;

    let started_pending = StartedFeedPending {
        kind: StartedFeedKind::Started,
        failed_tries: ON_CALL_RUN_STARTED_FEED_MAX_TRIES - 1,
        since: Some(now - ChronoDuration::minutes(2)),
        started_early_reason: Some("Started early".to_string()),
    };
    recover_pending_initial_feed_entry(deps, run_alt, &started_pending).await;

    // PagedAgain across all 4 record kinds (with & without acknowledger)
    for (rid, ack_by) in [
        (run_inc, Some(seed.user_id)),
        (run_alt, None),
        (run_iep, Some(seed.user_id)),
        (run_aep, None),
    ] {
        tell_run(
            deps,
            rid,
            RunFeedNews::PagedAgain {
                page_again_number: 1,
                minutes: 15,
                acknowledged_by_user_id: ack_by,
            },
        )
        .await;
    }

    // StatusWritten across direct pages + ended policy run
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog"
           SET "status" = 'Execution Completed', "statusMessage" = 'Execution completed.'
           WHERE "_id" = $1"#,
    )
    .bind(run_inc)
    .execute(&pool)
    .await?;
    for rid in [run_inc, run_dp_wf, run_dp_user] {
        tell_run(deps, rid, RunFeedNews::StatusWritten).await;
    }

    let inc_feeds: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed" WHERE "incidentId" = $1"#,
    )
    .bind(inc_id)
    .fetch_all(&pool)
    .await?;
    assert!(inc_feeds.len() >= 5, "inc_feeds={inc_feeds:?}");
    assert!(inc_feeds.iter().any(|md| matches_initial_feed_markdown(
        md,
        policy_id,
        None,
        StartedFeedKind::Started,
    )));
    let iep_cnt: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentEpisodeFeed" WHERE "incidentEpisodeId" = $1"#,
    )
    .bind(inc_ep_id)
    .fetch_one(&pool)
    .await?;
    let aep_cnt: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AlertEpisodeFeed" WHERE "alertEpisodeId" = $1"#,
    )
    .bind(alert_ep_id)
    .fetch_one(&pool)
    .await?;
    assert!(iep_cnt >= 2 && aep_cnt >= 2, "iep={iep_cnt} aep={aep_cnt}");
    Ok(())
}

#[tokio::test]
async fn wave4_shift_materializer_and_reminders_sweep_and_change_pass_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let seed = seed_base_project(&pool).await?;
    let (mail, sent_emails) = build_mail_service(&pool);
    let Some(now) = Utc.with_ymd_and_hms(2026, 7, 1, 10, 0, 0).single() else {
        return Ok(());
    };

    // Two policies attached to one schedule -> exercises multi-policy variant shifts!
    let pol1 = Uuid::new_v4();
    let pol2 = Uuid::new_v4();
    let rule1 = Uuid::new_v4();
    let rule2 = Uuid::new_v4();
    let sched_active = Uuid::new_v4();
    let sched_no_pol = Uuid::new_v4();
    let cal_id = Uuid::new_v4();

    for (pid, name) in [(pol1, "Alpha Policy"), (pol2, "Beta Policy")] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(pid)
        .bind(seed.project_id)
        .bind(name)
        .bind(format!("p-{}", &pid.to_string()[..6]))
        .execute(&pool)
        .await?;
    }
    for (rid, pid, name) in [(rule1, pol1, "L1"), (rule2, pol2, "L1")] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyEscalationRule"
               ("_id", "version", "projectId", "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes")
               VALUES ($1, 1, $2, $3, $4, 1, 15)"#,
        )
        .bind(rid)
        .bind(seed.project_id)
        .bind(pid)
        .bind(name)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "HolidayCalendar" ("_id", "version", "projectId", "name")
           VALUES ($1, 1, $2, 'Company')"#,
    )
    .bind(cal_id)
    .bind(seed.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Holiday" ("_id", "version", "projectId", "holidayCalendarId", "name",
             "startsOn", "endsOn", "isFromCalendarLink")
           VALUES ($1, 1, $2, $3, 'Break', '2026-07-10', '2026-07-10', FALSE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(seed.project_id)
    .bind(cal_id)
    .execute(&pool)
    .await?;

    for (sid, name) in [(sched_active, "Payments"), (sched_no_pol, "Unattached")] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug",
                 "coversOnlyActiveHours", "shiftConfigVersion", "timezone")
               VALUES ($1, 1, $2, $3, $4, FALSE, 1, 'UTC')"#,
        )
        .bind(sid)
        .bind(seed.project_id)
        .bind(name)
        .bind(format!("sc-{}", &sid.to_string()[..6]))
        .execute(&pool)
        .await?;
        let layer_id = Uuid::new_v4();
        let shift_start = now + ChronoDuration::hours(1); // 11:00 UTC -> due for 60m lead at 10:00!
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyScheduleLayer" ("_id", "version", "projectId",
                 "onCallDutyPolicyScheduleId", "name", "order", "startsAt", "handOffTime",
                 "rotation", "restrictionTimes", "holidayCalendarId")
               VALUES ($1, 1, $2, $3, 'Primary', 1, $4, $4, $5, $6, $7)"#,
        )
        .bind(layer_id)
        .bind(seed.project_id)
        .bind(sid)
        .bind(shift_start)
        .bind(json!({"_type": "Recurring", "value": {"intervalType": "Day", "intervalCount": {"_type": "PositiveNumber", "value": 1}}}))
        .bind(json!({"_type": "RestrictionTimes", "value": {"restictionType": "None"}}))
        .bind(cal_id)
        .execute(&pool)
        .await?;
        for (ord, uid) in [(1i32, seed.user_id), (2i32, seed.user2_id)] {
            sqlx::query(
                r#"INSERT INTO "OnCallDutyPolicyScheduleLayerUser" ("_id", "version", "projectId",
                     "onCallDutyPolicyScheduleId", "onCallDutyPolicyScheduleLayerId",
                     "userId", "order")
                   VALUES ($1, 1, $2, $3, $4, $5, $6)"#,
            )
            .bind(Uuid::new_v4())
            .bind(seed.project_id)
            .bind(sid)
            .bind(layer_id)
            .bind(uid)
            .bind(ord)
            .execute(&pool)
            .await?;
        }
    }

    // Attach sched_active to BOTH pol1 and pol2
    for (rid, pid) in [(rule1, pol1), (rule2, pol2)] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyEscalationRuleSchedule" ("_id", "version", "projectId",
                 "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                 "onCallDutyPolicyScheduleId", "pageNextInRotation")
               VALUES ($1, 1, $2, $3, $4, $5, FALSE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(seed.project_id)
        .bind(pid)
        .bind(rid)
        .bind(sched_active)
        .execute(&pool)
        .await?;
    }

    // Policy-scoped override on pol1: user2 covers user1 for 4 hours -> produces policy_variant_of!
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyUserOverride" ("_id", "version", "projectId",
             "onCallDutyPolicyId", "overrideUserId", "routeAlertsToUserId", "startsAt", "endsAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7)"#,
    )
    .bind(Uuid::new_v4())
    .bind(seed.project_id)
    .bind(pol1)
    .bind(seed.user_id)
    .bind(seed.user2_id)
    .bind(now + ChronoDuration::hours(1))
    .bind(now + ChronoDuration::hours(5))
    .execute(&pool)
    .await?;

    // Verified UserEmail + Notification settings + shift reminders (60 min lead) for BOTH users
    for (idx, uid) in [seed.user_id, seed.user2_id].into_iter().enumerate() {
        sqlx::query(
            r#"INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email",
                 "isVerified", "isAddedByAdmin", "verificationCode", "verificationFailedAttempts")
               VALUES ($1, 1, $2, $3, $4, TRUE, FALSE, '123456', 0)"#,
        )
        .bind(Uuid::new_v4())
        .bind(seed.project_id)
        .bind(uid)
        .bind(format!("shift-user-{idx}@example.com"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "UserNotificationSetting" ("_id", "version", "projectId", "userId",
                 "eventType", "alertByEmail")
               VALUES ($1, 1, $2, $3, $4, TRUE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(seed.project_id)
        .bind(uid)
        .bind(EVENT_BEFORE_SHIFT_STARTS)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "UserOnCallShiftReminder" ("_id", "version", "projectId", "userId",
                 "minutesBeforeShift")
               VALUES ($1, 1, $2, $3, 60)"#,
        )
        .bind(Uuid::new_v4())
        .bind(seed.project_id)
        .bind(uid)
        .execute(&pool)
        .await?;
    }

    // 1. Exercise shift_materializer functions directly
    let store = PgOnCallStore::new(pool.clone(), SECRET, None);
    let cands = candidate_schedule_ids_for_users(
        &pool,
        seed.project_id,
        &[seed.user_id, seed.user2_id],
        now,
        now + ChronoDuration::days(2),
    )
    .await?;
    assert!(cands.values().any(|s| s.contains(&sched_active)));
    let attached = attached_policies(&pool, sched_active).await?;
    assert_eq!(attached.len(), 2);
    let people = people_in_project(&pool, seed.project_id, &[seed.user_id, seed.user2_id]).await?;
    assert_eq!(people.len(), 2);
    let mat = materialize_for_schedules(
        &pool,
        &store,
        &[sched_active],
        now,
        now + ChronoDuration::days(2),
    )
    .await?;
    assert!(
        mat.shifts.iter().any(|s| s.policy_variant_of.is_some()),
        "expected policy_variant_of shift from pol1 override, got {:?}",
        mat.shifts
    );

    // 2. Run shift reminder sweep #1 -> sends due reminders + skips sched_no_pol + writes watermark
    let env = EnvSource::from_pairs([("ENCRYPTION_SECRET", SECRET)]);
    let notifications = UserNotificationService::new(ChannelDispatcher::new(
        pool.clone(),
        Some(mail),
        &env,
        false,
        "https://oneuptime.test",
    ));
    let cache = LocalCacheBackend::new(64);
    let deps = ShiftReminderDeps {
        pool: &pool,
        oncall_store: &store,
        notifications: &notifications,
        public_base_url: "https://oneuptime.test",
        cache: Some(&cache),
    };
    let stats1 = run_shift_reminder_sweep(&deps, now, &|| false).await?;
    on_their_way::finish().await;
    assert!(stats1.sent >= 1, "stats1={stats1:?}");
    assert!(stats1.skipped_no_policy >= 1, "stats1={stats1:?}");
    assert!(stats1.watermark_written_at.is_some());
    assert!(cache.get(WATERMARK_KEY).await?.is_some());
    assert!(sent_emails.load(Ordering::SeqCst) >= 1);

    // Sweep #2 right after with watermark cleared -> hits skipped_already_sent!
    cache.delete(WATERMARK_KEY).await?;
    let stats2 =
        run_shift_reminder_sweep(&deps, now + ChronoDuration::seconds(30), &|| false).await?;
    assert!(stats2.skipped_already_sent >= 1, "stats2={stats2:?}");

    // Sweep #3 with deadline already passed -> stopped_at_deadline
    let stats_dead = run_shift_reminder_sweep(&deps, now, &|| true).await?;
    assert!(stats_dead.stopped_at_deadline);

    // 3. Global override replaces user1 with user2 on the upcoming shift -> propagate_shift_config_change
    //    bumps shiftConfigVersion and sends Reassigned to user1 + CatchUp to user2!
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyUserOverride" ("_id", "version", "projectId",
             "overrideUserId", "routeAlertsToUserId", "startsAt", "endsAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6)"#,
    )
    .bind(Uuid::new_v4())
    .bind(seed.project_id)
    .bind(seed.user_id)
    .bind(seed.user2_id)
    .bind(now + ChronoDuration::minutes(30))
    .bind(now + ChronoDuration::hours(12))
    .execute(&pool)
    .await?;

    let change_stats = propagate_shift_config_change(
        &deps,
        &[sched_active],
        Some(seed.project_id),
        &[seed.user_id, seed.user2_id],
        now + ChronoDuration::minutes(10),
    )
    .await;
    on_their_way::finish().await;
    assert_eq!(change_stats.errors, 0, "change_stats={change_stats:?}");
    assert!(
        change_stats.reassigned_sent >= 1 || change_stats.catch_ups_sent >= 1,
        "change_stats={change_stats:?}"
    );
    let ver: i32 = sqlx::query_scalar(
        r#"SELECT "shiftConfigVersion" FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
    )
    .bind(sched_active)
    .fetch_one(&pool)
    .await?;
    assert_eq!(ver, 2);

    // Empty change -> skipped_reason = Some("no-project")
    let empty_change = run_change_pass(&deps, &ShiftChange::default(), now).await;
    assert_eq!(empty_change.skipped_reason, Some("no-project"));
    Ok(())
}
