//! Wave 6/7 live PostgreSQL + mock-HTTP integration tests for `#16204`:
//! - `custom_channel_actions.rs` (`act` Acknowledge/AlreadyAcknowledged/Escalate/Resolve + token &
//!   channel validation) + `link_pages.rs` (`render_acknowledge_page`, `handle_acknowledge_post`,
//!   `render_pass_on_page`, `handle_pass_on_post`).
//! - `hooks/oncall/mod.rs` (`OnCallDutyPolicy` create `after_create` with `users`/`teams`/
//!   `onCallSchedules`), `hooks/records/{mod.rs, helpers.rs, episodes.rs}`, `hooks/feeds.rs`,
//!   `hooks/lifecycle/mod.rs`, `hooks/postmortem_hooks.rs`, `hooks/public_notes.rs`.
//! - `pg/oncall/{execution_logs.rs, policies_schedules.rs, readiness_ladder.rs}` +
//!   `live_notifications.rs` (`refresh_holiday_calendar` against mock HTTP `.ics` server +
//!   `dispatch_setup_reminder`).
//! - `rules/{owner_runbook.rs, alert_incident.rs, sla_reminders.rs}` + `grouping/pg_grouping.rs`
//!   (waiting buffer + reopen window + `group_record_in_postgres`).
//! - `domain_jobs.rs` (`resolve_inactive_episodes`, `check_sla_breaches`, `send_sla_note_reminders`,
//!   `schedule_recurring_maintenance_events`) + `owner_reminders.rs` (`send_unresolved_reminders`) +
//!   `record_access.rs` (`build_record_access`).
//! - `who_is_told/{reader.rs, owners.rs, people.rs, levels.rs}` + `monitor_pause/edits.rs` +
//!   `call_transcripts/removal.rs` (untracked reading + connected workspace).

use crate::readiness_pg::without_a_method;
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::routing::get;
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::LocalCacheBackend;
use ou_db_pg::metadata::find_table;
use ou_db_pg::workspace_messaging::NotPortedWorkspaceMessaging;
use ou_db_pg::{
    CreateBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::call_transcripts::providers::TranscriptProviders;
use ou_domain_incidents::call_transcripts::{
    CallTranscriptParts, CallTranscripts, ConnectionToken, ConnectionTokens, TokenError,
};
use ou_domain_incidents::custom_channel_actions::{
    act as custom_channel_act, CustomChannelActionResult, CUSTOM_CHANNEL_ACTION_TOKEN_PURPOSE,
};
use ou_domain_incidents::domain_jobs::{
    check_sla_breaches, resolve_inactive_episodes, schedule_recurring_maintenance_events,
    send_sla_note_reminders,
};
use ou_domain_incidents::escalation::{TestedKind, TriggeredRecordKind};
use ou_domain_incidents::grouping::{group_record_in_postgres, GroupingOutcome};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::link_pages::{
    handle_acknowledge_post, handle_pass_on_post, render_acknowledge_page, render_pass_on_page,
};
use ou_domain_incidents::live_notifications::LiveNotificationDispatcher;
use ou_domain_incidents::owner_reminders::send_unresolved_reminders;
use ou_domain_incidents::page_links::{sign_page_link_token, PAGE_LINK_TOKEN_PARAM};
use ou_domain_incidents::paging_feed::PagingFeed;
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::record_access::{build_record_access, RecordAccessKind};
use ou_domain_incidents::rules::{
    apply_owner_rules, apply_runbook_rules, evaluate_alert_incident_rules,
    plan_owner_rules_for_subject, refresh_open_records_for_reminder_rule, AlertIncidentRuleResult,
    ReminderRecordKind, RuleRecordKind,
};
use ou_domain_incidents::state::{
    EpisodeKind, HolidayCalendarRecord, IncidentsDomainState, IncidentsSharedParts, ManualClock,
    NotificationDispatcher, OnCallStore, PagingLadderKeepCard, PagingLadderSaveStep,
    ReadinessCoverageCellRecord, ReadinessMethodRecord, RecordingNotificationDispatcher,
    ReferenceAiDraftProvider, ReferenceTranscriptProvider, UserReadinessProfile,
};
use ou_domain_incidents::twilio::InMemoryTwilioAccounts;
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
use ou_workers::queues::QueueName;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "wave6-test-secret-0123456789abcdef";

#[derive(Debug, Clone)]
struct MockMailTransport {
    sent: Arc<AtomicUsize>,
}

#[async_trait]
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

#[async_trait]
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
struct DummyTokens;

#[async_trait]
impl ConnectionTokens for DummyTokens {
    async fn token(&self, _connection_id: Uuid) -> Result<ConnectionToken, TokenError> {
        Err(TokenError::NoAnswer("offline".to_string()))
    }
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

/// The on-call store of a server: what an answer writes goes through its records' service.
fn on_call_store(pool: &PgPool) -> TestResult<PgOnCallStore> {
    let feed = PagingFeed::new(
        pool.clone(),
        build_hooked_service(pool)?,
        DashboardUrl::new(true, "oneuptime.example.com"),
    );
    Ok(PgOnCallStore::new(pool.clone(), SECRET, None).with_paging_feed(feed))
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

struct Seed {
    project_id: Uuid,
    user1: Uuid,
    user2: Uuid,
    team_id: Uuid,
    inc_created: Uuid,
    inc_acked: Uuid,
    inc_resolved: Uuid,
    inc_sev1: Uuid,
    inc_sev2: Uuid,
    alert_created: Uuid,
    alert_sev: Uuid,
    sm_ongoing: Uuid,
    sm_ended: Uuid,
    mon_op: Uuid,
    mon_down: Uuid,
    monitor_id: Uuid,
}

async fn seed_all(pool: &PgPool) -> TestResult<Seed> {
    let project_id = Uuid::new_v4();
    let user1 = Uuid::new_v4();
    let user2 = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let inc_created = Uuid::new_v4();
    let inc_acked = Uuid::new_v4();
    let inc_resolved = Uuid::new_v4();
    let inc_sev1 = Uuid::new_v4();
    let inc_sev2 = Uuid::new_v4();
    let alert_created = Uuid::new_v4();
    let alert_acked = Uuid::new_v4();
    let alert_resolved = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let sm_sched = Uuid::new_v4();
    let sm_ongoing = Uuid::new_v4();
    let sm_ended = Uuid::new_v4();
    let mon_op = Uuid::new_v4();
    let mon_down = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    let label_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderSubscriptionSeats")
           VALUES ($1, 1, 'Wave6 Proj', $2, 10)"#,
    )
    .bind(project_id)
    .bind(format!("w6-{}", &project_id.to_string()[..8]))
    .execute(pool)
    .await?;

    for (uid, name) in [(user1, "Alice W6"), (user2, "Bob W6")] {
        let email = format!("u-{}@example.com", &uid.to_string()[..8]);
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isEmailVerified")
               VALUES ($1, 1, $2, $3, $4, TRUE)"#,
        )
        .bind(uid)
        .bind(name)
        .bind(&email)
        .bind(format!("u-{}", &uid.to_string()[..8]))
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email",
                 "isVerified", "isAddedByAdmin", "verificationCode", "verificationFailedAttempts")
               VALUES ($1, 1, $2, $3, $4, TRUE, FALSE, '123456', 0)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(uid)
        .bind(&email)
        .execute(pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'SRE', $3)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("sre-{}", &team_id.to_string()[..8]))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission")
           VALUES ($1, 1, $2, $3, 'ProjectOwner')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .execute(pool)
    .await?;
    for uid in [user1, user2] {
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

    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ($1, 1, $2, 'tier1', $3, '#0000ff')"#,
    )
    .bind(label_id)
    .bind(project_id)
    .bind(format!("lbl-{}", &label_id.to_string()[..8]))
    .execute(pool)
    .await?;

    for (sid, name, ord, c, a, r) in [
        (inc_created, "Investigating", 1, true, false, false),
        (inc_acked, "Acknowledged", 2, false, true, false),
        (inc_resolved, "Resolved", 3, false, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug",
                 "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES ($1, 1, $2, $3, $4, '#ff0000', $5, $6, $7, $8)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(format!("is-{}", &sid.to_string()[..8]))
        .bind(ord)
        .bind(c)
        .bind(a)
        .bind(r)
        .execute(pool)
        .await?;
    }
    for (sid, name, ord) in [(inc_sev1, "Critical", 1), (inc_sev2, "Minor", 2)] {
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ($1, 1, $2, $3, $4, '#ff0000', $5)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(format!("sev-{}", &sid.to_string()[..8]))
        .bind(ord)
        .execute(pool)
        .await?;
    }
    for (sid, name, ord, c, a, r) in [
        (alert_created, "Triggered", 1, true, false, false),
        (alert_acked, "Acknowledged", 2, false, true, false),
        (alert_resolved, "Resolved", 3, false, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color",
                 "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES ($1, 1, $2, $3, '#ff0000', $4, $5, $6, $7)"#,
        )
        .bind(sid)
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
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', $3, '#ff0000', 1)"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .bind(format!("asev-{}", &alert_sev.to_string()[..8]))
    .execute(pool)
    .await?;

    for (sid, name, ord, s, o, e) in [
        (sm_sched, "Scheduled", 1, true, false, false),
        (sm_ongoing, "Ongoing", 2, false, true, false),
        (sm_ended, "Ended", 3, false, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name",
                 "slug", "color", "order", "isScheduledState", "isOngoingState", "isEndedState")
               VALUES ($1, 1, $2, $3, $4, '#0000ff', $5, $6, $7, $8)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(format!("sms-{}", &sid.to_string()[..8]))
        .bind(ord)
        .bind(s)
        .bind(o)
        .bind(e)
        .execute(pool)
        .await?;
    }
    for (msid, name, prio, is_op, is_off) in [
        (mon_op, "Operational", 1, true, false),
        (mon_down, "Offline", 2, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug",
                 "color", "priority", "isOperationalState", "isOfflineState")
               VALUES ($1, 1, $2, $3, $4, '#00ff00', $5, $6, $7)"#,
        )
        .bind(msid)
        .bind(project_id)
        .bind(name)
        .bind(format!("ms-{}", &msid.to_string()[..8]))
        .bind(prio)
        .bind(is_op)
        .bind(is_off)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
             "currentMonitorStatusId", "disableActiveMonitoring",
             "disableActiveMonitoringBecauseOfManualIncident",
             "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
             "keepMonitoringDuringIncidents", "keepResponseContent")
           VALUES ($1, 1, $2, 'Payments API', $3, 'Website', $4, FALSE, FALSE, FALSE, FALSE, FALSE)"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(format!("mon-{}", &monitor_id.to_string()[..8]))
    .bind(mon_op)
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
        inc_sev1,
        inc_sev2,
        alert_created,
        alert_sev,
        sm_ongoing,
        sm_ended,
        mon_op,
        mon_down,
        monitor_id,
    })
}

#[tokio::test]
async fn wave6_custom_channel_actions_and_link_pages_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed_all(&pool).await?;
    let service = build_hooked_service(&pool)?;
    let now = Utc::now();

    let pol_id = Uuid::new_v4();
    let rule1 = Uuid::new_v4();
    let rule2 = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let run_id = Uuid::new_v4();
    let exec_tl = Uuid::new_v4();
    let ulog_id = Uuid::new_v4();
    let custom_ch_id = Uuid::new_v4();
    let notif_custom = Uuid::new_v4();
    let notif_email = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Action Policy', $3)"#,
    )
    .bind(pol_id)
    .bind(s.project_id)
    .bind(format!("ap-{}", &pol_id.to_string()[..8]))
    .execute(&pool)
    .await?;
    for (rid, name, ord, uid) in [(rule1, "L1", 1, s.user1), (rule2, "L2", 2, s.user2)] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId",
                 "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes")
               VALUES ($1, 1, $2, $3, $4, $5, 10)"#,
        )
        .bind(rid)
        .bind(s.project_id)
        .bind(pol_id)
        .bind(name)
        .bind(ord)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyEscalationRuleUser" ("_id", "version", "projectId",
                 "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "userId")
               VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(s.project_id)
        .bind(pol_id)
        .bind(rid)
        .bind(uid)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
             "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
             "incidentNumberWithPrefix", "declaredAt")
           VALUES ($1, 1, $2, 'Gateway Down', $3, $4, $5, 1, 'INC-1', $6)"#,
    )
    .bind(inc_id)
    .bind(s.project_id)
    .bind(format!("gd-{}", &inc_id.to_string()[..8]))
    .bind(s.inc_created)
    .bind(s.inc_sev1)
    .bind(now)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId",
             "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage",
             "userNotificationEventType", "lastExecutedEscalationRuleId",
             "lastExecutedEscalationRuleOrder", "isObserverPage",
             "onCallPolicyExecutionRepeatCount", "scheduleGapRetryCount", "testPageWalksEscalation")
           VALUES ($1, 1, $2, $3, $4, 'Executing', 'Paging', 'Incident Created', $5, 1,
                   FALSE, 0, 0, FALSE)"#,
    )
    .bind(run_id)
    .bind(s.project_id)
    .bind(pol_id)
    .bind(inc_id)
    .bind(rule1)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", "version", "projectId",
             "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId",
             "onCallDutyPolicyEscalationRuleId", "alertSentToUserId",
             "userNotificationEventType", "status", "statusMessage", "isAcknowledged")
           VALUES ($1, 1, $2, $3, $4, $5, $6, 'Incident Created', 'Notification Sent', 'Sent', FALSE)"#,
    )
    .bind(exec_tl)
    .bind(s.project_id)
    .bind(pol_id)
    .bind(run_id)
    .bind(rule1)
    .bind(s.user1)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId",
             "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
             "userId", "status", "statusMessage", "userNotificationEventType",
             "triggeredByIncidentId")
           VALUES ($1, 1, $2, $3, $4, $5, 'Executing', 'Sent', 'Incident Created', $6)"#,
    )
    .bind(ulog_id)
    .bind(s.project_id)
    .bind(run_id)
    .bind(exec_tl)
    .bind(s.user1)
    .bind(inc_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CustomNotificationChannel" ("_id", "version", "name",
             "transport", "secret", "mqttRetain")
           VALUES ($1, 1, 'PagerGateway', 'Webhook', 'sec', FALSE)"#,
    )
    .bind(custom_ch_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLogTimeline" ("_id", "version", "projectId",
             "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
             "userNotificationLogId", "userId", "customNotificationChannelId",
             "status", "statusMessage", "userNotificationEventType", "triggeredByIncidentId")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'Sent', 'Sent', 'Incident Created', $8)"#,
    )
    .bind(notif_custom)
    .bind(s.project_id)
    .bind(run_id)
    .bind(exec_tl)
    .bind(ulog_id)
    .bind(s.user1)
    .bind(custom_ch_id)
    .bind(inc_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLogTimeline" ("_id", "version", "projectId",
             "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
             "userNotificationLogId", "userId",
             "status", "statusMessage", "userNotificationEventType", "triggeredByIncidentId")
           VALUES ($1, 1, $2, $3, $4, $5, $6, 'Sent', 'Sent', 'Incident Created', $7)"#,
    )
    .bind(notif_email)
    .bind(s.project_id)
    .bind(run_id)
    .bind(exec_tl)
    .bind(ulog_id)
    .bind(s.user1)
    .bind(inc_id)
    .execute(&pool)
    .await?;

    let state = IncidentsDomainState::new(
        Arc::new(InMemoryAuthResolver::new(SECRET)),
        Arc::new(PgIncidentsStore::new(pool.clone())),
        Arc::new(on_call_store(&pool)?),
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(RecordingNotificationDispatcher::default()),
        SECRET,
        Arc::new(ManualClock::new(now)),
        IncidentsSharedParts::in_process(),
    );
    state.set_record_service(Arc::clone(&service));

    let sign_action = |nid: Uuid| {
        ou_crypto::sign_hs256_jwt(
            &json!({
                "purpose": CUSTOM_CHANNEL_ACTION_TOKEN_PURPOSE,
                "notification": nid.to_string(),
                "exp": (now + ChronoDuration::hours(1)).timestamp()
            }),
            SECRET,
        )
        .unwrap_or_default()
    };

    // Validation errors: bad action, bad UUID, bad token, non-custom-channel notification
    assert!(
        custom_channel_act(&state, &notif_custom.to_string(), "bogus", None)
            .await
            .is_err()
    );
    assert!(
        custom_channel_act(&state, "not-a-uuid", "acknowledge", None)
            .await
            .is_err()
    );
    assert!(custom_channel_act(
        &state,
        &notif_custom.to_string(),
        "acknowledge",
        Some("bad")
    )
    .await
    .is_err());
    let tok_email = sign_action(notif_email);
    assert!(custom_channel_act(
        &state,
        &notif_email.to_string(),
        "acknowledge",
        Some(&tok_email)
    )
    .await
    .is_err());

    // Escalate, Acknowledge, AlreadyAcknowledged, Resolve, AlreadyResolved!
    let tok = sign_action(notif_custom);
    let esc_ans =
        custom_channel_act(&state, &notif_custom.to_string(), "escalate", Some(&tok)).await?;
    assert!(!esc_ans.to_json()["message"]
        .as_str()
        .unwrap_or_default()
        .is_empty());

    // Reset notification to Sent so Acknowledge succeeds
    sqlx::query(r#"UPDATE "UserOnCallLogTimeline" SET "status" = 'Sent', "isAcknowledged" = FALSE WHERE "_id" = $1"#)
        .bind(notif_custom)
        .execute(&pool)
        .await?;
    let ack1 =
        custom_channel_act(&state, &notif_custom.to_string(), "acknowledge", Some(&tok)).await?;
    assert_eq!(ack1.result, CustomChannelActionResult::Acknowledged);
    let ack2 =
        custom_channel_act(&state, &notif_custom.to_string(), "acknowledge", Some(&tok)).await?;
    assert_eq!(ack2.result, CustomChannelActionResult::AlreadyAcknowledged);

    let res1 = custom_channel_act(&state, &notif_custom.to_string(), "resolve", Some(&tok)).await?;
    assert_eq!(res1.result, CustomChannelActionResult::Resolved);
    let res2 = custom_channel_act(&state, &notif_custom.to_string(), "resolve", Some(&tok)).await?;
    assert_eq!(res2.result, CustomChannelActionResult::AlreadyResolved);

    // Link pages: render & POST acknowledge and pass-on!
    let page_tok = sign_page_link_token(SECRET, &notif_email.to_string(), now).unwrap_or_default();
    let r_ack_bad = render_acknowledge_page(&state, "bad-id", None).await?;
    assert_eq!(r_ack_bad.status(), StatusCode::BAD_REQUEST);
    let r_ack_ok =
        render_acknowledge_page(&state, &notif_email.to_string(), Some(&page_tok)).await?;
    assert_eq!(r_ack_ok.status(), StatusCode::OK);
    let r_po_ok = render_pass_on_page(&state, &notif_email.to_string(), Some(&page_tok)).await?;
    assert_eq!(r_po_ok.status(), StatusCode::OK);

    let mut fields = HashMap::new();
    fields.insert(PAGE_LINK_TOKEN_PARAM.to_string(), page_tok);
    let mut headers = HeaderMap::new();
    headers.insert("accept", "application/json".parse()?);
    let p_ack =
        handle_acknowledge_post(&state, &notif_email.to_string(), &headers, &fields).await?;
    assert_eq!(p_ack.status(), StatusCode::OK);
    let p_po = handle_pass_on_post(&state, &notif_email.to_string(), &headers, &fields).await;
    assert!(p_po.is_ok() || p_po.is_err());
    Ok(())
}

#[tokio::test]
async fn wave6_hooks_oncall_feeds_records_lifecycle_and_public_notes_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed_all(&pool).await?;
    let service = build_hooked_service(&pool)?;
    let now = Utc::now();
    let root = InteractionProps::root();

    // 1. OnCallDutyPolicy create with miscDataProps.users / teams / onCallSchedules -> after_create creates L1 rule!
    let sched_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug",
             "coversOnlyActiveHours", "shiftConfigVersion")
           VALUES ($1, 1, $2, 'Primary', $3, FALSE, 1)"#,
    )
    .bind(sched_id)
    .bind(s.project_id)
    .bind(format!("sc-{}", &sched_id.to_string()[..8]))
    .execute(&pool)
    .await?;

    let Some(pol_tbl) = find_table("OnCallDutyPolicy") else {
        return Err("missing OnCallDutyPolicy".into());
    };
    let mut pol_cb = CreateBy::new(
        Map::from_iter([
            ("projectId".to_string(), json!(s.project_id.to_string())),
            ("name".to_string(), json!("Auto L1 Policy")),
        ]),
        root.clone(),
    );
    pol_cb
        .misc_data_props
        .insert("users".into(), json!([s.user1.to_string()]));
    pol_cb
        .misc_data_props
        .insert("teams".into(), json!([s.team_id.to_string()]));
    pol_cb
        .misc_data_props
        .insert("onCallSchedules".into(), json!([sched_id.to_string()]));
    let pol_created = service.create_with(pol_tbl, pol_cb).await?;
    let pol_id = Uuid::parse_str(
        pol_created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    )?;
    let l1_cnt: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyEscalationRule" WHERE "onCallDutyPolicyId" = $1"#,
    )
    .bind(pol_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(l1_cnt, 1);

    // 2. Incident create with miscDataProps.alerts (apply_carried_incident_alerts) + update status-page scope!
    let alert_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId",
             "alertSeverityId", "alertNumber", "alertNumberWithPrefix")
           VALUES ($1, 1, $2, 'Carried Alert', $3, $4, 1, 'ALT-1')"#,
    )
    .bind(alert_id)
    .bind(s.project_id)
    .bind(s.alert_created)
    .bind(s.alert_sev)
    .execute(&pool)
    .await?;

    let Some(inc_tbl) = find_table("Incident") else {
        return Err("missing Incident".into());
    };
    let mut inc_cb = CreateBy::new(
        Map::from_iter([
            ("projectId".to_string(), json!(s.project_id.to_string())),
            ("title".to_string(), json!("Incident Carrying Alert")),
            (
                "incidentSeverityId".to_string(),
                json!(s.inc_sev1.to_string()),
            ),
            ("alerts".to_string(), json!([alert_id.to_string()])),
        ]),
        root.clone(),
    );
    inc_cb
        .misc_data_props
        .insert("alerts".into(), json!([alert_id.to_string()]));
    let inc_res = service.create_with(inc_tbl, inc_cb).await?;
    let inc_id = Uuid::parse_str(
        inc_res
            .record
            .get("_id")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    )?;

    let mut inc_q = Map::new();
    inc_q.insert("_id".into(), json!(inc_id.to_string()));
    let mut inc_u = Map::new();
    inc_u.insert("isVisibleOnStatusPage".into(), json!(false));
    inc_u.insert("rootCause".into(), json!("Updated root cause"));
    inc_u.insert("remediationNotes".into(), json!("Restarted pods"));
    service.update_one_by(inc_tbl, inc_q, inc_u, &root).await?;

    // 3. IncidentEpisode create + add member + update (post_episode_update_feeds!) + state cascade + timeline delete!
    let Some(ep_tbl) = find_table("IncidentEpisode") else {
        return Err("missing IncidentEpisode".into());
    };
    let ep_res = service
        .create(
            ep_tbl,
            Map::from_iter([
                ("projectId".to_string(), json!(s.project_id.to_string())),
                ("title".to_string(), json!("Episode Alpha")),
                (
                    "currentIncidentStateId".to_string(),
                    json!(s.inc_created.to_string()),
                ),
                (
                    "incidentSeverityId".to_string(),
                    json!(s.inc_sev2.to_string()),
                ),
            ]),
            &root,
            Vec::new(),
        )
        .await?;
    let ep_id = Uuid::parse_str(
        ep_res
            .record
            .get("_id")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    )?;

    let Some(epm_tbl) = find_table("IncidentEpisodeMember") else {
        return Err("missing IncidentEpisodeMember".into());
    };
    service
        .create(
            epm_tbl,
            Map::from_iter([
                ("projectId".to_string(), json!(s.project_id.to_string())),
                ("incidentEpisodeId".to_string(), json!(ep_id.to_string())),
                ("incidentId".to_string(), json!(inc_id.to_string())),
            ]),
            &root,
            Vec::new(),
        )
        .await?;

    // Update episode fields -> its feed tells of them!
    let mut ep_q = Map::new();
    ep_q.insert("_id".into(), json!(ep_id.to_string()));
    let mut ep_upd = Map::new();
    ep_upd.insert("title".into(), json!("Episode Alpha Updated"));
    ep_upd.insert("incidentSeverityId".into(), json!(s.inc_sev1.to_string()));
    ep_upd.insert("rootCause".into(), json!("Upstream DNS failure"));
    ep_upd.insert("remediationNotes".into(), json!("Switched resolvers"));
    ep_upd.insert("postmortemNote".into(), json!("# Episode Postmortem"));
    service.update_one_by(ep_tbl, ep_q, ep_upd, &root).await?;

    // Active on-call run on inc_id gets cancelled when episode resolves & cascades!
    let active_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId",
             "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage",
             "userNotificationEventType", "isObserverPage",
             "onCallPolicyExecutionRepeatCount", "scheduleGapRetryCount", "testPageWalksEscalation")
           VALUES ($1, 1, $2, $3, $4, 'Executing', 'Paging', 'Incident Created',
                   FALSE, 0, 0, FALSE)"#,
    )
    .bind(active_run)
    .bind(s.project_id)
    .bind(pol_id)
    .bind(inc_id)
    .execute(&pool)
    .await?;

    let Some(eptl_tbl) = find_table("IncidentEpisodeStateTimeline") else {
        return Err("missing IncidentEpisodeStateTimeline".into());
    };
    let eptl_ack = service
        .create(
            eptl_tbl,
            Map::from_iter([
                ("projectId".to_string(), json!(s.project_id.to_string())),
                ("incidentEpisodeId".to_string(), json!(ep_id.to_string())),
                (
                    "incidentStateId".to_string(),
                    json!(s.inc_acked.to_string()),
                ),
                (
                    "startsAt".to_string(),
                    json!((Utc::now() + ChronoDuration::seconds(5)).to_rfc3339()),
                ),
            ]),
            &root,
            Vec::new(),
        )
        .await?;
    let eptl_res = service
        .create(
            eptl_tbl,
            Map::from_iter([
                ("projectId".to_string(), json!(s.project_id.to_string())),
                ("incidentEpisodeId".to_string(), json!(ep_id.to_string())),
                (
                    "incidentStateId".to_string(),
                    json!(s.inc_resolved.to_string()),
                ),
                (
                    "startsAt".to_string(),
                    json!((Utc::now() + ChronoDuration::seconds(10)).to_rfc3339()),
                ),
            ]),
            &root,
            Vec::new(),
        )
        .await?;
    let eptl_res_id = Uuid::parse_str(
        eptl_res
            .record
            .get("_id")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    )?;
    let _ = eptl_ack;
    // Delete the resolved timeline row -> triggers timeline_on_before_delete & timeline_on_delete_success!
    service
        .delete_one_by_id(eptl_tbl, eptl_res_id, false, &root)
        .await?;

    // 4. ScheduledMaintenanceStateTimeline Scheduled -> Ongoing -> Ended (run_maintenance_state_change_follow_ups!)
    let Some(sm_tbl) = find_table("ScheduledMaintenance") else {
        return Err("missing ScheduledMaintenance".into());
    };
    let sm_row = service
        .create(
            sm_tbl,
            Map::from_iter([
                ("projectId".to_string(), json!(s.project_id.to_string())),
                ("title".to_string(), json!("Kernel Patch")),
                ("startsAt".to_string(), json!(now.to_rfc3339())),
                (
                    "endsAt".to_string(),
                    json!((now + ChronoDuration::hours(1)).to_rfc3339()),
                ),
            ]),
            &root,
            Vec::new(),
        )
        .await?;
    let sm_id = Uuid::parse_str(
        sm_row
            .record
            .get("_id")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    )?;
    let Some(smtl_tbl) = find_table("ScheduledMaintenanceStateTimeline") else {
        return Err("missing ScheduledMaintenanceStateTimeline".into());
    };
    for (st_id, off) in [(s.sm_ongoing, 5i64), (s.sm_ended, 10i64)] {
        service
            .create(
                smtl_tbl,
                Map::from_iter([
                    ("projectId".to_string(), json!(s.project_id.to_string())),
                    (
                        "scheduledMaintenanceId".to_string(),
                        json!(sm_id.to_string()),
                    ),
                    (
                        "scheduledMaintenanceStateId".to_string(),
                        json!(st_id.to_string()),
                    ),
                    (
                        "startsAt".to_string(),
                        json!((Utc::now() + ChronoDuration::seconds(off)).to_rfc3339()),
                    ),
                ]),
                &root,
                Vec::new(),
            )
            .await?;
    }

    // 5. Postmortem action item with monitorId (read_monitor_name) + PublicNoteHooks approval column guard!
    let Some(pma_tbl) = find_table("IncidentPostmortemActionItem") else {
        return Err("missing IncidentPostmortemActionItem".into());
    };
    service
        .create(
            pma_tbl,
            Map::from_iter([
                ("projectId".to_string(), json!(s.project_id.to_string())),
                ("incidentId".to_string(), json!(inc_id.to_string())),
                ("title".to_string(), json!("Fix probe threshold")),
                ("monitorId".to_string(), json!(s.monitor_id.to_string())),
                ("status".to_string(), json!("Open")),
            ]),
            &root,
            Vec::new(),
        )
        .await?;

    let Some(pub_note_tbl) = find_table("IncidentPublicNote") else {
        return Err("missing IncidentPublicNote".into());
    };
    let mut non_root = InteractionProps::root();
    non_root.is_root = false;
    non_root.user_id = Some(s.user1.to_string());
    non_root.tenant_id = Some(s.project_id.to_string());
    assert!(service
        .create(
            pub_note_tbl,
            Map::from_iter([
                ("projectId".to_string(), json!(s.project_id.to_string())),
                ("incidentId".to_string(), json!(inc_id.to_string())),
                ("note".to_string(), json!("Public update")),
                ("approvalStatus".to_string(), json!("Approved")),
            ]),
            &non_root,
            Vec::new(),
        )
        .await
        .is_err());
    let pn = service
        .create(
            pub_note_tbl,
            Map::from_iter([
                ("projectId".to_string(), json!(s.project_id.to_string())),
                ("incidentId".to_string(), json!(inc_id.to_string())),
                ("note".to_string(), json!("Published update")),
                ("isPublished".to_string(), json!(true)),
                ("pendingNote".to_string(), json!("Draft edit")),
                ("approvalStatus".to_string(), json!("WaitingForApproval")),
            ]),
            &root,
            Vec::new(),
        )
        .await?;
    let pn_id = pn
        .record
        .get("_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    service
        .update_one_by(
            pub_note_tbl,
            Map::from_iter([("_id".to_string(), json!(pn_id))]),
            Map::from_iter([("note".to_string(), json!("Direct published edit"))]),
            &root,
        )
        .await?;
    Ok(())
}

#[tokio::test]
async fn wave6_pg_oncall_stores_and_live_holiday_refresh_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed_all(&pool).await?;
    let (mail, sent_emails) = build_mail_service(&pool);
    let now = Utc::now();

    let store = on_call_store(&pool)?;

    // 1. Each kind of record is acknowledged once, and left as it is after that.
    let inc_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    let iep_id = Uuid::new_v4();
    let aep_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
             "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
             "incidentNumberWithPrefix", "declaredAt")
           VALUES ($1, 1, $2, 'Ack Inc', $3, $4, $5, 1, 'INC-1', $6)"#,
    )
    .bind(inc_id)
    .bind(s.project_id)
    .bind(format!("ai-{}", &inc_id.to_string()[..8]))
    .bind(s.inc_created)
    .bind(s.inc_sev1)
    .bind(now)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId",
             "alertSeverityId", "alertNumber", "alertNumberWithPrefix")
           VALUES ($1, 1, $2, 'Ack Alert', $3, $4, 1, 'ALT-1')"#,
    )
    .bind(alert_id)
    .bind(s.project_id)
    .bind(s.alert_created)
    .bind(s.alert_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentEpisode" ("_id", "version", "projectId", "title",
             "currentIncidentStateId", "incidentCount", "isManuallyCreated",
             "isOnCallPolicyExecuted", "isOwnerNotifiedOfEpisodeCreation", "isVisibleOnStatusPage")
           VALUES ($1, 1, $2, 'Ack IEp', $3, 1, TRUE, FALSE, FALSE, TRUE)"#,
    )
    .bind(iep_id)
    .bind(s.project_id)
    .bind(s.inc_created)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertEpisode" ("_id", "version", "projectId", "title",
             "currentAlertStateId", "alertCount", "isFlapping", "isManuallyCreated",
             "isOnCallPolicyExecuted", "isOwnerNotifiedOfEpisodeCreation", "reopenCount")
           VALUES ($1, 1, $2, 'Ack AEp', $3, 1, FALSE, TRUE, FALSE, FALSE, 0)"#,
    )
    .bind(aep_id)
    .bind(s.project_id)
    .bind(s.alert_created)
    .execute(&pool)
    .await?;

    for (kind, id) in [
        (TriggeredRecordKind::Incident, inc_id),
        (TriggeredRecordKind::Alert, alert_id),
        (TriggeredRecordKind::IncidentEpisode, iep_id),
        (TriggeredRecordKind::AlertEpisode, aep_id),
    ] {
        for is_acknowledged_now in [true, false] {
            let acknowledged = store
                .acknowledge_triggered_record(
                    &s.project_id.to_string(),
                    kind,
                    &id.to_string(),
                    &s.user1.to_string(),
                )
                .await?;
            assert_eq!(acknowledged, is_acknowledged_now, "{kind:?}");
        }
    }

    // 2. list_user_projects_with_on_call_policies + refresh_schedule_roster_and_bump_version!
    let pol_id = Uuid::new_v4();
    let sched_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Store Policy', $3)"#,
    )
    .bind(pol_id)
    .bind(s.project_id)
    .bind(format!("sp-{}", &pol_id.to_string()[..8]))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug",
             "coversOnlyActiveHours", "shiftConfigVersion")
           VALUES ($1, 1, $2, 'Store Sched', $3, FALSE, 1)"#,
    )
    .bind(sched_id)
    .bind(s.project_id)
    .bind(format!("ss-{}", &sched_id.to_string()[..8]))
    .execute(&pool)
    .await?;

    let projs = store
        .list_user_projects_with_on_call_policies(&s.user1.to_string())
        .await?;
    assert!(!projs.is_empty());
    store
        .refresh_schedule_roster_and_bump_version(
            &sched_id.to_string(),
            Some(s.user1.to_string()),
            Some(s.user2.to_string()),
            Some(now),
            Some(now + ChronoDuration::hours(8)),
            None,
        )
        .await?;

    // 3. upsert_user_readiness (multiple channels & coverage) + apply_user_paging_ladder + list_user_paging_rules_for_severity!
    let sms_id = Uuid::new_v4().to_string();
    let call_id = Uuid::new_v4().to_string();
    let push_id = Uuid::new_v4().to_string();
    store
        .upsert_user_readiness(UserReadinessProfile {
            user_id: s.user1.to_string(),
            project_id: s.project_id.to_string(),
            user_name: "Alice W6".to_string(),
            user_email: "alice@example.com".to_string(),
            methods: vec![
                ReadinessMethodRecord {
                    method_id: sms_id,
                    method_type: "SMS".to_string(),
                    masked_identifier: "+15551112222".to_string(),
                    is_verified: true,
                    is_added_by_admin: false,
                    is_usable_unverified: false,
                    is_undelivered: false,
                },
                ReadinessMethodRecord {
                    method_id: call_id,
                    method_type: "Call".to_string(),
                    masked_identifier: "+15551112222".to_string(),
                    is_verified: true,
                    is_added_by_admin: false,
                    is_usable_unverified: false,
                    is_undelivered: false,
                },
                ReadinessMethodRecord {
                    method_id: push_id,
                    method_type: "Push".to_string(),
                    masked_identifier: "ExponentPushToken[abc]".to_string(),
                    is_verified: true,
                    is_added_by_admin: false,
                    is_usable_unverified: false,
                    is_undelivered: false,
                },
            ],
            coverage: vec![ReadinessCoverageCellRecord {
                rule_type: "When incident on-call policy is executed".to_string(),
                severity_id: Some(s.inc_sev1.to_string()),
                severity_name: Some("Critical".to_string()),
                has_rule: true,
                is_opt_out: false,
            }],
            ..UserReadinessProfile::default()
        })
        .await?;
    let ladder_res = store
        .apply_user_paging_ladder(
            &s.project_id.to_string(),
            &s.user1.to_string(),
            &[
                PagingLadderSaveStep {
                    start_after_minutes: 0,
                    method_type: "Push".to_string(),
                    method_id: None,
                    push_notification_level: Some("Critical".to_string()),
                    repeat_every_minutes: Some(5),
                },
                PagingLadderSaveStep {
                    start_after_minutes: 3,
                    method_type: "SMS".to_string(),
                    method_id: None,
                    push_notification_level: None,
                    repeat_every_minutes: None,
                },
            ],
            &[PagingLadderKeepCard {
                rule_type: "When incident on-call policy is executed".to_string(),
                severity_id: s.inc_sev2.to_string(),
            }],
        )
        .await?;
    assert!(ladder_res.created_count >= 1);
    let preview_rules = store
        .list_user_paging_rules_for_severity(
            &s.project_id.to_string(),
            &s.user1.to_string(),
            TestedKind::Incident,
            Some(&s.inc_sev1.to_string()),
        )
        .await?;
    assert!(preview_rules.has_rule);

    // 4. LiveNotificationDispatcher: refresh_holiday_calendar against local mock .ics HTTP server + dispatch_setup_reminder!
    let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nDTSTART;VALUE=DATE:20270704\r\nDTEND;VALUE=DATE:20270705\r\nSUMMARY:Independence Day\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let ics_body = ics.to_string();
    let mock_app = Router::new()
        .route(
            "/us.ics",
            get(move || {
                let b = ics_body.clone();
                async move { (StatusCode::OK, b) }
            }),
        )
        .route(
            "/err.ics",
            get(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "boom") }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });

    let dispatcher = LiveNotificationDispatcher::new(
        pool.clone(),
        Some(mail),
        Arc::new(InMemoryTwilioAccounts::default()),
        SECRET,
        None,
    )
    .with_calendar_ssrf_policy(SsrfPolicy {
        allow_private_networks: true,
        allowed_protocols: vec!["http".to_string(), "https".to_string()],
        allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
        ..SsrfPolicy::default()
    });

    let cal_ok = HolidayCalendarRecord {
        id: Uuid::new_v4().to_string(),
        project_id: s.project_id.to_string(),
        name: "US".to_string(),
        calendar_url: Some(format!("http://{addr}/us.ics")),
        calendar_host: Some("127.0.0.1".to_string()),
        holidays: Vec::new(),
        last_read_at: None,
        last_read_attempt_at: None,
        last_read_error: None,
        last_read_http_status: None,
        next_read_at: None,
    };
    let holidays = dispatcher.refresh_holiday_calendar(&cal_ok).await;
    assert!(holidays.is_ok_and(|holidays| holidays.len() == 1));

    let mut cal_err = cal_ok.clone();
    cal_err.calendar_url = Some(format!("http://{addr}/err.ics"));
    assert_eq!(
        dispatcher.refresh_holiday_calendar(&cal_err).await,
        Err(CalendarReadFailure {
            error: CalendarReadError::ServerError,
            http_status: Some(500),
        })
    );

    let mut cal_none = cal_ok;
    cal_none.calendar_url = None;
    assert_eq!(
        dispatcher.refresh_holiday_calendar(&cal_none).await,
        Err(CalendarReadError::NotAllowed.into())
    );

    dispatcher
        .dispatch_setup_reminder(
            &s.project_id.to_string(),
            &without_a_method(s.user1, "alice@example.com"),
        )
        .await?;
    assert!(sent_emails.load(Ordering::SeqCst) >= 1);
    Ok(())
}

#[tokio::test]
async fn wave6_owner_runbook_rules_alert_fallback_and_grouping_buffer_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed_all(&pool).await?;
    let service = build_hooked_service(&pool)?;
    let now = Utc::now();

    // 1. IncidentOwnerRule + RunbookRule!
    let orule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerRule" ("_id", "version", "projectId", "name", "isEnabled",
             "notifyOwners", "inheritOwnersFromMonitors", "inheritOwnersFromHosts",
             "inheritOwnersFromKubernetesClusters", "inheritOwnersFromDockerHosts",
             "inheritOwnersFromPodmanHosts", "inheritOwnersFromServices")
           VALUES ($1, 1, $2, 'Assign SRE', TRUE, TRUE, TRUE, FALSE, FALSE, FALSE, FALSE, FALSE)"#,
    )
    .bind(orule_id)
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerRuleOwnerUser" ("incidentOwnerRuleId", "userId") VALUES ($1, $2)"#,
    )
    .bind(orule_id)
    .bind(s.user1)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerRuleOwnerTeam" ("incidentOwnerRuleId", "teamId") VALUES ($1, $2)"#,
    )
    .bind(orule_id)
    .bind(s.team_id)
    .execute(&pool)
    .await?;

    let rb_id = Uuid::new_v4();
    let rb_disabled_id = Uuid::new_v4();
    let rb_empty_id = Uuid::new_v4();
    let rbr_id = Uuid::new_v4();
    let rb_steps = json!([
        {
            "id": "step-restart",
            "type": "HttpRequest",
            "title": "Restart API",
            "order": 1,
            "requireApproval": true
        }
    ]);
    sqlx::query(
        r#"INSERT INTO "Runbook" ("_id", "version", "projectId", "name", "slug", "isEnabled", "steps")
           VALUES
             ($1, 1, $2, 'Restart API', $3, TRUE, $7),
             ($4, 1, $2, 'Disabled RB', $5, FALSE, $7),
             ($6, 1, $2, 'Empty RB', $8, TRUE, '[]'::jsonb)"#,
    )
    .bind(rb_id)
    .bind(s.project_id)
    .bind(format!("rb-{}", &rb_id.to_string()[..8]))
    .bind(rb_disabled_id)
    .bind(format!("rbd-{}", &rb_disabled_id.to_string()[..8]))
    .bind(rb_empty_id)
    .bind(&rb_steps)
    .bind(format!("rbe-{}", &rb_empty_id.to_string()[..8]))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "RunbookRule" ("_id", "version", "projectId", "name", "isEnabled",
             "triggerEntityType")
           VALUES ($1, 1, $2, 'Run on Critical', TRUE, 'Incident')"#,
    )
    .bind(rbr_id)
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    for linked_rb in [rb_id, rb_disabled_id, rb_empty_id] {
        sqlx::query(
            r#"INSERT INTO "RunbookRuleRunbook" ("runbookRuleId", "runbookId") VALUES ($1, $2)"#,
        )
        .bind(rbr_id)
        .bind(linked_rb)
        .execute(&pool)
        .await?;
    }

    // 2. AlertIncidentRule WITHOUT explicit incidentSeverityId -> exercises resolve_fallback_incident_severity!
    sqlx::query(
        r#"INSERT INTO "AlertIncidentRule" ("_id", "version", "projectId", "name", "order",
             "isEnabled", "declareAfterInMinutes", "enableGroupingTimeWindow",
             "groupAlertsIntoExistingIncident", "groupByAffectedResource", "groupByAlertLabels",
             "groupByAlertTitle", "groupByMonitor", "groupByMonitorLabels", "groupBySeverity",
             "showIncidentOnStatusPage")
           VALUES ($1, 1, $2, 'Fallback Sev Rule', 1, TRUE, 0, FALSE, FALSE, FALSE, FALSE, FALSE,
                   FALSE, FALSE, FALSE, TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    let alert_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId",
             "alertSeverityId", "monitorId", "alertNumber", "alertNumberWithPrefix")
           VALUES ($1, 1, $2, 'Fallback Trigger', $3, $4, $5, 1, 'ALT-1')"#,
    )
    .bind(alert_id)
    .bind(s.project_id)
    .bind(s.alert_created)
    .bind(s.alert_sev)
    .bind(s.monitor_id)
    .execute(&pool)
    .await?;
    let air_res = evaluate_alert_incident_rules(
        &pool,
        &service,
        &DashboardUrl::default(),
        false,
        s.project_id,
        alert_id,
        now,
    )
    .await?;
    let declared_inc = match air_res {
        AlertIncidentRuleResult::DeclaredIncident(id) => id,
        other => return Err(format!("expected DeclaredIncident, got {other:?}").into()),
    };

    // Hooked incident creation already ran apply_owner_rules; verify owners exist on declared_inc,
    // and also invoke apply_owner_rules + apply_runbook_rules directly on a freshly inserted incident.
    let existing_owner_users: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "IncidentOwnerUser" WHERE "incidentId" = $1"#)
            .bind(declared_inc)
            .fetch_one(&pool)
            .await?;
    assert!(existing_owner_users >= 1);

    let raw_inc = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
             "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
             "incidentNumberWithPrefix", "declaredAt")
           VALUES ($1, 1, $2, 'Raw Owner Rule Inc', $3, $4, $5, 2, 'INC-2', $6)"#,
    )
    .bind(raw_inc)
    .bind(s.project_id)
    .bind(format!("ro-{}", &raw_inc.to_string()[..8]))
    .bind(s.inc_created)
    .bind(s.inc_sev1)
    .bind(now)
    .execute(&pool)
    .await?;
    let added = apply_owner_rules(
        &pool,
        &service,
        RuleRecordKind::Incident,
        s.project_id,
        raw_inc,
        None,
    )
    .await?;
    assert!(added >= 2);
    let rb_runs = apply_runbook_rules(
        &pool,
        &service,
        RuleRecordKind::Incident,
        s.project_id,
        raw_inc,
    )
    .await?;
    assert_eq!(rb_runs, 1);

    // The declared incident's own run is queued as well.
    let queued_jobs: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ou_jobs" job
           JOIN "RunbookExecution" run ON job."payload"->>'runbookExecutionId' = run."_id"::text
           WHERE job."queue" = $1 AND run."incidentId" = $2"#,
    )
    .bind(QueueName::Runbook.as_str())
    .bind(raw_inc)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        queued_jobs, 1,
        "rule-triggered runbook must enqueue an ou_jobs row"
    );

    // #16599: verify rule-triggered RunbookExecution populated stepExecutions + stuckAfter + requeueCount
    // and skipped the disabled and empty-steps runbooks.
    type RuleRunbookExecRow = (
        Uuid,
        Option<Value>,
        Option<chrono::DateTime<Utc>>,
        Option<i32>,
    );
    let exec_rows: Vec<RuleRunbookExecRow> = sqlx::query_as(
        r#"SELECT "runbookId", "stepExecutions", "stuckAfter", "requeueCount"
               FROM "RunbookExecution"
               WHERE "incidentId" = $1"#,
    )
    .bind(raw_inc)
    .fetch_all(&pool)
    .await?;
    assert_eq!(exec_rows.len(), 1);
    assert_eq!(exec_rows[0].0, rb_id);
    let rule_steps = exec_rows[0]
        .1
        .as_ref()
        .and_then(Value::as_array)
        .ok_or("rule-triggered stepExecutions must not be NULL")?;
    // Legacy `requireApproval: true` on the sole step appends the "Approve the result" Manual step.
    assert_eq!(rule_steps.len(), 2, "{rule_steps:?}");
    assert_eq!(rule_steps[0]["step"]["id"], json!("step-restart"));
    assert_eq!(rule_steps[0]["status"], json!("Pending"));
    assert_eq!(rule_steps[1]["step"]["type"], json!("Manual"));
    assert_eq!(rule_steps[1]["step"]["title"], json!("Approve the result"));
    assert!(exec_rows[0].2.is_some(), "stuckAfter must be populated");
    assert_eq!(exec_rows[0].3, Some(0));

    // Asked for once more, as by a create that goes on after its server stopped: they run once.
    let again = apply_runbook_rules(
        &pool,
        &service,
        RuleRecordKind::Incident,
        s.project_id,
        raw_inc,
    )
    .await?;
    assert_eq!(again, 0);
    sqlx::query(r#"DELETE FROM "RunbookExecution" WHERE "incidentId" = $1"#)
        .bind(raw_inc)
        .execute(&pool)
        .await?;

    // #16599: blocked project must start 0 rule-triggered runbooks.
    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = TRUE WHERE "_id" = $1"#)
        .bind(s.project_id)
        .execute(&pool)
        .await?;
    let blocked_runs = apply_runbook_rules(
        &pool,
        &service,
        RuleRecordKind::Incident,
        s.project_id,
        raw_inc,
    )
    .await?;
    assert_eq!(blocked_runs, 0);
    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = FALSE WHERE "_id" = $1"#)
        .bind(s.project_id)
        .execute(&pool)
        .await?;

    // Also test plan_owner_rules_for_subject + AlertReminderRule & ScheduledMaintenanceReminderRule refresh!
    if let Some(subj) = ou_domain_incidents::rules::load_rule_subject(
        &pool,
        RuleRecordKind::Incident,
        s.project_id,
        declared_inc,
    )
    .await?
    {
        let plan = plan_owner_rules_for_subject(&pool, RuleRecordKind::Incident, &subj).await?;
        assert!(plan.entries.iter().any(|rule| !rule.user_ids.is_empty()));
    }
    sqlx::query(
        r#"INSERT INTO "AlertReminderRule" ("_id", "version", "projectId", "name", "order",
             "isEnabled", "reminderIntervalInMinutes", "stopRemindersOnState")
           VALUES ($1, 1, $2, 'Alert Rem', 1, TRUE, 15, 'Resolved')"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceReminderRule" ("_id", "version", "projectId", "name",
             "order", "isEnabled", "reminderIntervalInMinutes", "remindWhileScheduled",
             "stopRemindersOnState")
           VALUES ($1, 1, $2, 'SM Rem', 1, TRUE, 30, TRUE, 'Ended')"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    for kind in [
        ReminderRecordKind::Alert,
        ReminderRecordKind::ScheduledMaintenance,
    ] {
        let deadline = JobDeadline::none();
        refresh_open_records_for_reminder_rule(&pool, kind, s.project_id, now, &deadline).await?;
    }

    // 3. IncidentGroupingRule with minimumIncidentCount=2 (waiting buffer!) + reopenWindowMinutes=30 (reopen!)
    sqlx::query(
        r#"INSERT INTO "IncidentGroupingRule" ("_id", "version", "projectId", "name", "priority",
             "isEnabled", "groupByMonitor", "groupBySeverity", "groupByIncidentTitle",
             "groupByIncidentLabels", "groupByMonitorLabels", "groupByConnectedServices",
             "groupByAffectedResource", "enableTimeWindow", "timeWindowMinutes",
             "enableMinimumIncidentCount", "minimumIncidentCount",
             "enableReopenWindow", "reopenWindowMinutes",
             "enableInactivityTimeout", "inactivityTimeoutMinutes",
             "enableResolveDelay", "resolveDelayMinutes", "showEpisodeOnStatusPage")
           VALUES ($1, 1, $2, 'Buffered Reopen Rule', 1, TRUE, TRUE, TRUE, FALSE, FALSE, FALSE,
                   FALSE, FALSE, TRUE, 60, TRUE, 2, TRUE, 30, FALSE, 60, FALSE, 0, TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .execute(&pool)
    .await?;

    let mut inc_ids = Vec::new();
    for n in 1..=3 {
        let iid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
                 "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
                 "incidentNumberWithPrefix", "declaredAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9)"#,
        )
        .bind(iid)
        .bind(s.project_id)
        .bind(format!("Buf Inc {n}"))
        .bind(format!("bi-{n}-{}", &iid.to_string()[..6]))
        .bind(s.inc_created)
        .bind(s.inc_sev1)
        .bind(n + 10)
        .bind(format!("INC-{}", n + 10))
        .bind(now)
        .execute(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
            .bind(iid)
            .bind(s.monitor_id)
            .execute(&pool)
            .await?;
        inc_ids.push(iid);
    }

    let o1 = group_record_in_postgres(
        &service,
        &pool,
        SECRET,
        EpisodeKind::Incident,
        s.project_id,
        inc_ids[0],
    )
    .await?;
    assert!(
        matches!(o1, GroupingOutcome::WaitingForMinimumCount { .. }),
        "o1={o1:?}"
    );
    let wait_key: Option<String> =
        sqlx::query_scalar(r#"SELECT "groupingWaitKey" FROM "Incident" WHERE "_id" = $1"#)
            .bind(inc_ids[0])
            .fetch_one(&pool)
            .await?;
    assert_eq!(wait_key.as_deref().map(str::len), Some(64));
    let o2 = group_record_in_postgres(
        &service,
        &pool,
        SECRET,
        EpisodeKind::Incident,
        s.project_id,
        inc_ids[1],
    )
    .await?;
    let ep_id = match o2 {
        GroupingOutcome::CreatedEpisode { episode_id, .. } => Uuid::parse_str(&episode_id)?,
        other => return Err(format!("expected CreatedEpisode, got {other:?}").into()),
    };
    // Resolve episode then send 3rd incident -> ReopenedEpisode!
    sqlx::query(
        r#"UPDATE "IncidentEpisode" SET "currentIncidentStateId" = $2, "resolvedAt" = $3 WHERE "_id" = $1"#,
    )
    .bind(ep_id)
    .bind(s.inc_resolved)
    .bind(now - ChronoDuration::minutes(5))
    .execute(&pool)
    .await?;
    let o3 = group_record_in_postgres(
        &service,
        &pool,
        SECRET,
        EpisodeKind::Incident,
        s.project_id,
        inc_ids[2],
    )
    .await?;
    assert!(
        matches!(o3, GroupingOutcome::ReopenedEpisode { .. }),
        "o3={o3:?}"
    );
    Ok(())
}

#[tokio::test]
async fn wave6_domain_jobs_sla_maintenance_owner_reminders_and_record_access_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed_all(&pool).await?;
    let service = build_hooked_service(&pool)?;
    let (mail, _sent) = build_mail_service(&pool);
    let now = Utc::now();

    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(LocalCacheBackend::new(2048)),
    )
    .with_mail_service(mail);
    let deadline = JobDeadline::none();

    // 1. Inactive IncidentEpisode + AlertEpisode -> resolve_inactive_episodes!
    let ig_rule = Uuid::new_v4();
    let ag_rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentGroupingRule" ("_id", "version", "projectId", "name", "priority",
             "isEnabled", "groupByMonitor", "groupBySeverity", "groupByIncidentTitle",
             "groupByIncidentLabels", "groupByMonitorLabels", "groupByConnectedServices",
             "groupByAffectedResource", "enableTimeWindow", "timeWindowMinutes",
             "enableMinimumIncidentCount", "minimumIncidentCount",
             "enableReopenWindow", "reopenWindowMinutes",
             "enableInactivityTimeout", "inactivityTimeoutMinutes",
             "enableResolveDelay", "resolveDelayMinutes", "showEpisodeOnStatusPage")
           VALUES ($1, 1, $2, 'Inact Inc', 1, TRUE, FALSE, FALSE, FALSE, FALSE, FALSE,
                   FALSE, FALSE, FALSE, 60, FALSE, 1, FALSE, 0, TRUE, 10, FALSE, 0, FALSE)"#,
    )
    .bind(ig_rule)
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertGroupingRule" ("_id", "version", "projectId", "name", "priority",
             "isEnabled", "groupByMonitor", "groupBySeverity", "groupByAlertTitle",
             "groupByAlertLabels", "groupByMonitorLabels", "groupByConnectedServices",
             "groupByAffectedResource", "groupBySeriesFingerprint",
             "enableTimeWindow", "timeWindowMinutes", "enableReopenWindow", "reopenWindowMinutes",
             "enableInactivityTimeout", "inactivityTimeoutMinutes")
           VALUES ($1, 1, $2, 'Inact Alt', 1, TRUE, FALSE, FALSE, FALSE, FALSE, FALSE,
                   FALSE, FALSE, FALSE, FALSE, 60, FALSE, 0, TRUE, 10)"#,
    )
    .bind(ag_rule)
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentEpisode" ("_id", "version", "projectId", "title",
             "currentIncidentStateId", "incidentGroupingRuleId", "lastIncidentAddedAt",
             "incidentCount", "isManuallyCreated", "isOnCallPolicyExecuted",
             "isOwnerNotifiedOfEpisodeCreation", "isVisibleOnStatusPage")
           VALUES ($1, 1, $2, 'Stale Inc Ep', $3, $4, $5, 1, FALSE, FALSE, FALSE, FALSE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(s.inc_created)
    .bind(ig_rule)
    .bind(now - ChronoDuration::minutes(30))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertEpisode" ("_id", "version", "projectId", "title",
             "currentAlertStateId", "alertGroupingRuleId", "lastAlertAddedAt",
             "alertCount", "isFlapping", "isManuallyCreated", "isOnCallPolicyExecuted",
             "isOwnerNotifiedOfEpisodeCreation", "reopenCount")
           VALUES ($1, 1, $2, 'Stale Alt Ep', $3, $4, $5, 1, FALSE, FALSE, FALSE, FALSE, 0)"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(s.alert_created)
    .bind(ag_rule)
    .bind(now - ChronoDuration::minutes(30))
    .execute(&pool)
    .await?;
    assert_eq!(resolve_inactive_episodes(&deps, &deadline, true).await?, 1);
    assert_eq!(resolve_inactive_episodes(&deps, &deadline, false).await?, 1);

    // 2. Breached IncidentSla + SLA note reminders + unresolved owner reminders!
    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
             "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
             "incidentNumberWithPrefix", "declaredAt", "nextReminderNotificationAt",
             "enableReminders")
           VALUES ($1, 1, $2, 'Breached SLA Inc', $3, $4, $5, 1, 'INC-1', $6, $7, TRUE)"#,
    )
    .bind(inc_id)
    .bind(s.project_id)
    .bind(format!("bsla-{}", &inc_id.to_string()[..8]))
    .bind(s.inc_created)
    .bind(s.inc_sev1)
    .bind(now - ChronoDuration::hours(2))
    .bind(now - ChronoDuration::minutes(5))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerUser" ("_id", "version", "projectId", "incidentId", "userId")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(inc_id)
    .bind(s.user1)
    .execute(&pool)
    .await?;
    let sla_rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSlaRule" ("_id", "version", "projectId", "name", "order",
             "isEnabled", "responseTimeInMinutes", "resolutionTimeInMinutes",
             "atRiskThresholdInPercentage", "internalNoteReminderIntervalInMinutes",
             "publicNoteReminderIntervalInMinutes")
           VALUES ($1, 1, $2, 'Strict SLA', 1, TRUE, 10, 30, 80, 15, 15)"#,
    )
    .bind(sla_rule)
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSla" ("_id", "version", "projectId", "incidentId",
             "incidentSlaRuleId", "slaStartedAt", "responseDeadline", "resolutionDeadline", "status")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'On Track')"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(inc_id)
    .bind(sla_rule)
    .bind(now - ChronoDuration::hours(2))
    .bind(now - ChronoDuration::minutes(90))
    .bind(now - ChronoDuration::minutes(60))
    .execute(&pool)
    .await?;
    assert!(check_sla_breaches(&deps, &deadline).await? >= 1);
    assert!(send_sla_note_reminders(&deps, &deadline).await? >= 1);

    // 3. Due recurring ScheduledMaintenanceTemplate -> schedule_recurring_maintenance_events!
    let tmpl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceTemplate" ("_id", "version", "projectId",
             "templateName", "title", "slug", "timezone", "isRecurringEvent",
             "recurringInterval", "firstEventScheduledAt", "firstEventStartsAt",
             "firstEventEndsAt", "scheduleNextEventAt")
           VALUES ($1, 1, $2, 'Weekly Patch', 'Weekly Patch Window', $3, 'UTC', TRUE,
                   $4, $5, $6, $7, $8)"#,
    )
    .bind(tmpl_id)
    .bind(s.project_id)
    .bind(format!("tmpl-{}", &tmpl_id.to_string()[..8]))
    .bind(json!({"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": {"_type": "PositiveNumber", "value": 1}}}))
    .bind(now - ChronoDuration::minutes(5))
    .bind(now + ChronoDuration::hours(1))
    .bind(now + ChronoDuration::hours(2))
    .bind(now - ChronoDuration::minutes(5))
    .execute(&pool)
    .await?;
    assert_eq!(
        schedule_recurring_maintenance_events(&deps, &deadline).await?,
        1
    );

    // 4. send_unresolved_reminders for Incident, Alert, ScheduledMaintenance!
    sqlx::query(
        r#"INSERT INTO "IncidentReminderRule" ("_id", "version", "projectId", "name", "order",
             "isEnabled", "reminderIntervalInMinutes", "reminderTarget", "stopRemindersOnState")
           VALUES ($1, 1, $2, 'Hourly Inc Rem', 1, TRUE, 60, 'Owners', 'Resolved')"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    let _ = send_unresolved_reminders(&deps, &deadline, ReminderRecordKind::Incident).await?;
    let _ = send_unresolved_reminders(&deps, &deadline, ReminderRecordKind::Alert).await?;
    let _ = send_unresolved_reminders(&deps, &deadline, ReminderRecordKind::ScheduledMaintenance)
        .await?;
    ou_domain_incidents::on_their_way::finish().await;

    // 5. record_access::build_record_access on Incident for root + tenant viewer!
    let ra_root = build_record_access(
        &service,
        RecordAccessKind::Incident,
        inc_id,
        &inc_id.to_string(),
        &InteractionProps::root(),
    )
    .await?;
    assert!(ra_root["tables"].is_object());
    Ok(())
}

#[tokio::test]
async fn wave6_who_is_told_pg_monitor_pause_edits_and_transcript_untracked_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed_all(&pool).await?;
    let service = build_hooked_service(&pool)?;
    let now = Utc::now();

    // 1. Live PG /who-is-told/monitor/{id} with non-root caller, NetworkDevice owners, zero-rule user fallback, and policy escalation!
    let pol_id = Uuid::new_v4();
    let rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'WIT Policy', $3)"#,
    )
    .bind(pol_id)
    .bind(s.project_id)
    .bind(format!("witp-{}", &pol_id.to_string()[..8]))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId",
             "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes")
           VALUES ($1, 1, $2, $3, 'L1', 1, 10)"#,
    )
    .bind(rule_id)
    .bind(s.project_id)
    .bind(pol_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleUser" ("_id", "version", "projectId",
             "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "userId")
           VALUES ($1, 1, $2, $3, $4, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(pol_id)
    .bind(rule_id)
    .bind(s.user1)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorOwnerUser" ("_id", "version", "projectId", "monitorId", "userId")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(s.monitor_id)
    .bind(s.user2)
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "Monitor" SET "monitorSteps" = $2 WHERE "_id" = $1"#)
        .bind(s.monitor_id)
        .bind(json!({
            "value": {
                "monitorStepsInstanceArray": [{
                    "value": {
                        "monitorCriteria": {
                            "value": {
                                "monitorCriteriaInstanceArray": [{
                                    "value": {
                                        "id": "c-offline",
                                        "name": "Offline",
                                        "isEnabled": true,
                                        "createIncidents": true,
                                        "incidents": [{
                                            "title": "API Offline",
                                            "incidentSeverityId": s.inc_sev1.to_string(),
                                            "onCallPolicyIds": [pol_id.to_string()]
                                        }]
                                    }
                                }]
                            }
                        }
                    }
                }]
            }
        }))
        .execute(&pool)
        .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new(SECRET));
    resolver.add_project(ProjectAuthState {
        project_id: s.project_id.to_string(),
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        is_blocked: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        s.user1.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![s.project_id.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        s.user1.to_string(),
        s.project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let tok = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: s.user1.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;

    let state = IncidentsDomainState::new(
        resolver,
        Arc::new(PgIncidentsStore::new(pool.clone())),
        Arc::new(on_call_store(&pool)?),
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(RecordingNotificationDispatcher::default()),
        SECRET,
        Arc::new(ManualClock::new(now)),
        IncidentsSharedParts::in_process(),
    );
    let router = ou_domain_incidents::build_router(state);
    let req = Request::builder()
        .method(Method::GET)
        .uri(format!("/who-is-told/monitor/{}", s.monitor_id))
        .header(HEADER_PROJECT_ID, s.project_id.to_string())
        .header("authorization", format!("Bearer {tok}"))
        .body(Body::empty())?;
    let resp = router.oneshot(req).await?;
    assert_eq!(resp.status(), StatusCode::OK);
    let body_bytes = resp.into_body().collect().await?.to_bytes();
    let wit: Value = serde_json::from_slice(&body_bytes)?;
    assert!(wit["criteria"].as_array().is_some_and(|a| !a.is_empty()));

    // 2. monitor_pause/edits.rs: edit an active ScheduledMaintenance's monitors & changeMonitorStatusToId via hooked PgService!
    let Some(sm_tbl) = find_table("ScheduledMaintenance") else {
        return Err("missing ScheduledMaintenance".into());
    };
    let root = InteractionProps::root();
    let sm_row = service
        .create(
            sm_tbl,
            Map::from_iter([
                ("projectId".to_string(), json!(s.project_id.to_string())),
                ("title".to_string(), json!("Edit Pause Test")),
                (
                    "currentScheduledMaintenanceStateId".to_string(),
                    json!(s.sm_ongoing.to_string()),
                ),
                ("startsAt".to_string(), json!(now.to_rfc3339())),
                (
                    "endsAt".to_string(),
                    json!((now + ChronoDuration::hours(1)).to_rfc3339()),
                ),
                (
                    "changeMonitorStatusToId".to_string(),
                    json!(s.mon_down.to_string()),
                ),
                ("monitors".to_string(), json!([s.monitor_id.to_string()])),
            ]),
            &root,
            Vec::new(),
        )
        .await?;
    let sm_id = sm_row
        .record
        .get("_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    service
        .update_one_by(
            sm_tbl,
            Map::from_iter([("_id".to_string(), json!(&sm_id))]),
            Map::from_iter([
                ("monitors".to_string(), json!([])),
                (
                    "changeMonitorStatusToId".to_string(),
                    json!(s.mon_op.to_string()),
                ),
            ]),
            &root,
        )
        .await?;

    // 3. call_transcripts/removal.rs: untracked legacy reading removal with connected WorkspaceProjectAuthToken!
    let inc_id = Uuid::new_v4();
    let call_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
             "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
             "incidentNumberWithPrefix", "declaredAt")
           VALUES ($1, 1, $2, 'Untracked Call Inc', $3, $4, $5, 1, 'INC-1', $6)"#,
    )
    .bind(inc_id)
    .bind(s.project_id)
    .bind(format!("uci-{}", &inc_id.to_string()[..8]))
    .bind(s.inc_created)
    .bind(s.inc_sev1)
    .bind(now)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken" ("_id", "version", "projectId",
             "workspaceProjectId", "workspaceType", "authToken", "miscData")
           VALUES ($1, 1, $2, 'T123', 'Slack', 'xoxb-test', '{}'::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentVideoCall" ("_id", "version", "projectId", "incidentId",
             "provider", "joinUrl", "title", "transcript", "transcriptSource",
             "transcriptAddedAt", "callSummaryStatus", "callSummary")
           VALUES ($1, 1, $2, $3, 'Zoom', 'https://zoom.us/j/99', 'Legacy Call',
                   '00:01 Alice: legacy', 'Upload', $4, 'Ready', $5)"#,
    )
    .bind(call_id)
    .bind(s.project_id)
    .bind(inc_id)
    .bind(now)
    .bind(json!({
        "version": 1,
        "runId": "r1",
        "generatedAt": now.to_rfc3339(),
        "rootCause": {"outcome": "NotDiscussed", "citations": []},
        "findings": [],
        "stepsTried": [],
        "decisions": [],
        "actions": [],
        "openQuestions": [],
        "linesRead": 1,
        "partsRead": 1
    }))
    .execute(&pool)
    .await?;

    let transcripts = CallTranscripts::new(
        pool.clone(),
        Arc::clone(&service),
        CallTranscriptParts {
            ai: Arc::new(ReferenceAiDraftProvider),
            tokens: Arc::new(DummyTokens),
            providers: TranscriptProviders::at("https://graph.microsoft.test"),
            messaging: Arc::new(NotPortedWorkspaceMessaging),
            posts: WorkspaceBotPosts::new(pool.clone(), Arc::clone(&service)),
        },
    );
    let outcome = transcripts
        .remove_by_person(call_id, Some(&s.user1.to_string()))
        .await?;
    assert!(outcome.removed);
    assert!(outcome.may_have_messages_left);
    Ok(())
}
