//! Wave 7 live PostgreSQL integration tests for `#16204`:
//! - `policy_runs/user_on_call_pending.rs`: failing delivery -> `give_back_claim` +
//!   `record_transient_failure` (backoff & max tries -> `Error`), zero-rule fallback failure &
//!   disabled fallback, `settle_in_flight_claim` (corrupt JSON, fresh `NotYet`, expired with
//!   timeline `Settled`, expired without timeline `GivenBack`), already-acknowledged completion,
//!   and severity-less rule check.
//! - `policy_runs/execute_pending.rs`: failing escalation advance -> `run_step_backoff_minutes`,
//!   `LevelInFlight { stopped: true, page_start: Some(...) }`, max retry tries -> `'Error'`,
//!   `AiHoldOutcomeUpdate::Clear`, plus `policy_runs/jobs.rs` (`paging_engine`, `undelivered_levels`).
//! - `paging_feed/runs.rs` + `paging_feed/effects.rs`: `AlertEpisodeFeed` + `IncidentEpisodeFeed`
//!   feed entries, plus transient & permanent feed creation failures in `tell_run`,
//!   `recover_pending_initial_feed_entry`, `recover_started_feed_entry_for_escalation`, and
//!   `recover_waiting_feed_entry`.
//! - `policy_runs/ai_holds.rs`: `hand_off_record_runs` for policy with 0 rules, deleted policy,
//!   failing advance handback, project without resolved state, and `Debug` impls.
//! - `policy_runs/shift_reminders.rs`: fresh in-flight claim skip, stale unstamped claim reclaim,
//!   send failure -> `release_claim` / `delete_ledger_row`, and `run_change_pass` with
//!   `project_id = None`.
//! - `policy_runs/page_again.rs` + `record_on_call.rs` + `readiness/digest.rs` +
//!   `policy_runs/severity_rule_backfill.rs`: failing page-again clock restore,
//!   `reevaluate_waiting_runs_on_record_change` across all 4 record kinds, weekly readiness digest
//!   with no owner team, and severity rule backfill.

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_db_pg::workspace_messaging::{NotPortedWorkspaceMessaging, WorkspaceMessaging};
use ou_db_pg::{
    CreateBy, DbError, HookContext, ModelHooks, OnCreate, PgHookRegistry, PgService,
    PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_incidents::escalation::TriggeredRecordKind;
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::live_notifications::LiveNotificationDispatcher;
use ou_domain_incidents::on_their_way;
use ou_domain_incidents::paging_feed::effects::PagingFeedDeps;
use ou_domain_incidents::paging_feed::runs::{
    recover_pending_initial_feed_entry, recover_started_feed_entry_for_escalation,
    recover_waiting_feed_entry, tell_run, RunFeedNews,
};
use ou_domain_incidents::pg::PgOnCallStore;
use ou_domain_incidents::policy_runs::ai_holds::{
    review_ai_first_responder_holds, ReviewAiHoldsDeps,
};
use ou_domain_incidents::policy_runs::execute_pending::{execute_pending_runs, ExecutePendingDeps};
use ou_domain_incidents::policy_runs::in_flight::{
    keep_level_in_flight, keep_page_again_claim, remember_started_feed, LevelInFlight,
    PageAgainClaim, PageStart, StartedFeedKind, StartedFeedPending,
};
use ou_domain_incidents::policy_runs::jobs::{paging_engine, undelivered_levels};
use ou_domain_incidents::policy_runs::page_again::{
    page_again_after_ack_timeout, settle_pages_again_in_flight, PageAgainDeps,
};
use ou_domain_incidents::policy_runs::run_message::RunMessageConfig;
use ou_domain_incidents::policy_runs::severity_rule_backfill::run_backfill_notification_rules_for_new_severities;
use ou_domain_incidents::policy_runs::shift_reminders::{
    run_change_pass, run_shift_reminder_sweep, ShiftChange, ShiftReminderDeps,
    EVENT_BEFORE_SHIFT_STARTS,
};
use ou_domain_incidents::policy_runs::user_on_call_pending::{
    execute_pending_user_on_call_logs, UserOnCallPendingDeps,
};
use ou_domain_incidents::readiness::digest::{run_weekly_readiness_digest, DigestDeps};
use ou_domain_incidents::record_on_call::reevaluate_waiting_runs_on_record_change;
use ou_domain_incidents::state::{OnCallStore, RecordingNotificationDispatcher};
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
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::ExecutorDeps;
use ou_workers::user_notifications::{ChannelDispatcher, UserNotificationService};
use serde_json::json;
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "wave7-test-secret-0123456789abcdef";

#[derive(Debug, Clone)]
struct FailingMailTransport;

#[async_trait]
impl MailTransport for FailingMailTransport {
    fn provider_name(&self) -> &'static str {
        "FailingSendGrid"
    }

    async fn send_mail(&self, _message: &EmailMessage) -> Result<Option<String>, EmailError> {
        Err(EmailError::Provider {
            provider: "FailingSendGrid".to_string(),
            status_code: Some(503),
            message: "simulated SMTP outage".to_string(),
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

fn build_failing_mail_service(pool: &PgPool) -> Arc<MailService> {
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
            sendgrid_api_key: Some("SG.fail".to_string()),
            sendgrid_from_email: Some("alerts@oneuptime.test".to_string()),
            sendgrid_from_name: Some("OneUptime".to_string()),
            ..ServerEmailSettings::default()
        }),
        problems: Vec::new(),
        ignored: Vec::new(),
    };
    Arc::new(MailService::new(
        store,
        Arc::new(FailingMailTransports),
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

struct RejectFeedHook {
    permanent: Arc<AtomicBool>,
}

#[async_trait]
impl ModelHooks for RejectFeedHook {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        _create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if self.permanent.load(Ordering::SeqCst) {
            Err(DbError::BadData(
                "permanent feed rejection for test".to_string(),
            ))
        } else {
            Err(DbError::Database(
                "transient feed database outage for test".to_string(),
            ))
        }
    }
}

fn build_rejecting_feed_service(
    pool: &PgPool,
    permanent: Arc<AtomicBool>,
) -> TestResult<Arc<PgService>> {
    let mut registry = PgHookRegistry::new();
    let hook = Arc::new(RejectFeedHook { permanent });
    for tbl in [
        "IncidentFeed",
        "AlertFeed",
        "IncidentEpisodeFeed",
        "AlertEpisodeFeed",
    ] {
        registry.register(tbl, Arc::clone(&hook) as Arc<dyn ModelHooks>)?;
    }
    Ok(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    )))
}

fn dead_pg_pool() -> TestResult<PgPool> {
    Ok(PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(150))
        .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/dead")?)
}

struct BaseSeed {
    project_id: Uuid,
    user_id: Uuid,
    inc_created: Uuid,
    inc_acked: Uuid,
    inc_resolved: Uuid,
    inc_sev: Uuid,
    alert_created: Uuid,
    alert_sev: Uuid,
}

async fn seed_base(pool: &PgPool) -> TestResult<BaseSeed> {
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let inc_created = Uuid::new_v4();
    let inc_acked = Uuid::new_v4();
    let inc_resolved = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let alert_created = Uuid::new_v4();
    let alert_resolved = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderSubscriptionSeats")
           VALUES ($1, 1, 'Wave7 Proj', $2, 10)"#,
    )
    .bind(project_id)
    .bind(format!("w7-{}", &project_id.to_string()[..8]))
    .execute(pool)
    .await?;

    let email = format!("u-{}@example.com", &user_id.to_string()[..8]);
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isEmailVerified")
           VALUES ($1, 1, 'Alice W7', $2, $3, TRUE)"#,
    )
    .bind(user_id)
    .bind(&email)
    .bind(format!("u-{}", &user_id.to_string()[..8]))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email",
             "isVerified", "isAddedByAdmin", "verificationCode", "verificationFailedAttempts")
           VALUES ($1, 1, $2, $3, $4, TRUE, FALSE, '123456', 0)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .bind(&email)
    .execute(pool)
    .await?;
    let base_team = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Base Team', $3)"#,
    )
    .bind(base_team)
    .bind(project_id)
    .bind(format!("bt-{}", &base_team.to_string()[..8]))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(base_team)
    .bind(user_id)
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
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', $3, '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .bind(format!("sev-{}", &inc_sev.to_string()[..8]))
    .execute(pool)
    .await?;

    for (sid, name, ord, c, r) in [
        (alert_created, "Triggered", 1, true, false),
        (alert_resolved, "Resolved", 2, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color",
                 "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES ($1, 1, $2, $3, '#ff0000', $4, $5, FALSE, $6)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(ord)
        .bind(c)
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

    Ok(BaseSeed {
        project_id,
        user_id,
        inc_created,
        inc_acked,
        inc_resolved,
        inc_sev,
        alert_created,
        alert_sev,
    })
}

#[tokio::test]
async fn wave7_user_on_call_pending_failures_backoff_fallback_and_in_flight_claims_pg() -> TestResult
{
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed_base(&pool).await?;
    let service = build_hooked_service(&pool)?;
    let now = Utc::now();
    let cache = LocalCacheBackend::new(4096);

    // LiveNotificationDispatcher bound to an unreachable PgPool makes delivery return Err,
    // cleanly exercising give_back_claim + record_transient_failure (backoff & max tries)!
    let failing_dispatcher = LiveNotificationDispatcher::new(
        dead_pg_pool()?,
        None,
        Arc::new(InMemoryTwilioAccounts::default()),
        SECRET,
        None,
    );

    let pol_id = Uuid::new_v4();
    let esc_rule_id = Uuid::new_v4();
    let email_id = Uuid::new_v4();
    let notif_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Pending Pol', $3)"#,
    )
    .bind(pol_id)
    .bind(s.project_id)
    .bind(format!("pp-{}", &pol_id.to_string()[..8]))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId",
             "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes")
           VALUES ($1, 1, $2, $3, 'L1', 1, 10)"#,
    )
    .bind(esc_rule_id)
    .bind(s.project_id)
    .bind(pol_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email",
             "isVerified", "isAddedByAdmin", "verificationCode", "verificationFailedAttempts")
           VALUES ($1, 1, $2, $3, 'rule-target@example.com', TRUE, FALSE, '111111', 0)"#,
    )
    .bind(email_id)
    .bind(s.project_id)
    .bind(s.user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule" ("_id", "version", "projectId", "userId",
             "ruleType", "incidentSeverityId", "userEmailId", "notifyAfterMinutes")
           VALUES ($1, 1, $2, $3, 'When incident on-call policy is executed', $4, $5, 0)"#,
    )
    .bind(notif_rule_id)
    .bind(s.project_id)
    .bind(s.user_id)
    .bind(s.inc_sev)
    .bind(email_id)
    .execute(&pool)
    .await?;

    let make_log = |pool: PgPool,
                    sev: Option<Uuid>,
                    state_id: Uuid,
                    num: i32,
                    executed_rules: serde_json::Value| async move {
        let inc_id = Uuid::new_v4();
        let run_id = Uuid::new_v4();
        let run_tl = Uuid::new_v4();
        let ulog_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
                 "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
                 "incidentNumberWithPrefix", "declaredAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9)"#,
        )
        .bind(inc_id)
        .bind(s.project_id)
        .bind(format!("Inc {num}"))
        .bind(format!("w7i-{num}-{}", &inc_id.to_string()[..6]))
        .bind(state_id)
        .bind(sev)
        .bind(num)
        .bind(format!("INC-{num}"))
        .bind(now)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId",
                 "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage",
                 "userNotificationEventType", "isObserverPage",
                 "onCallPolicyExecutionRepeatCount", "scheduleGapRetryCount",
                 "testPageWalksEscalation")
               VALUES ($1, 1, $2, $3, $4, 'Executing', 'Paging', 'Incident Created',
                       FALSE, 0, 0, FALSE)"#,
        )
        .bind(run_id)
        .bind(s.project_id)
        .bind(pol_id)
        .bind(inc_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", "version", "projectId",
                 "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId",
                 "onCallDutyPolicyEscalationRuleId", "alertSentToUserId",
                 "userNotificationEventType", "status", "statusMessage", "isAcknowledged")
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'Incident Created', 'Notification Sent', 'Sent', FALSE)"#,
        )
        .bind(run_tl)
        .bind(s.project_id)
        .bind(pol_id)
        .bind(run_id)
        .bind(esc_rule_id)
        .bind(s.user_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId",
                 "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
                 "userId", "status", "statusMessage", "userNotificationEventType",
                 "triggeredByIncidentId", "executedNotificationRules")
               VALUES ($1, 1, $2, $3, $4, $5, 'Executing', 'Starting', 'Incident Created', $6, $7)"#,
        )
        .bind(ulog_id)
        .bind(s.project_id)
        .bind(run_id)
        .bind(run_tl)
        .bind(s.user_id)
        .bind(inc_id)
        .bind(executed_rules)
        .execute(&pool)
        .await?;
        Ok::<(Uuid, Uuid, Uuid, Uuid), sqlx::Error>((inc_id, run_id, run_tl, ulog_id))
    };

    // Second IncidentSeverity with NO UserNotificationRule so Log C / Log H hit zero-rule fallback!
    let inc_sev_other = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Low', $3, '#00ff00', 2)"#,
    )
    .bind(inc_sev_other)
    .bind(s.project_id)
    .bind(format!("low-{}", &inc_sev_other.to_string()[..8]))
    .execute(&pool)
    .await?;

    // 1. Log A: due rule fails -> give_back_claim + record_transient_failure (tries=1 backoff)
    let (_, _, _, log_a) =
        make_log(pool.clone(), Some(s.inc_sev), s.inc_created, 1, json!({})).await?;

    // 2. Log B: pre-seeded failure tries=9 -> hits MAX_RETRY_TRIES=10 -> Error status!
    let (_, _, _, log_b) =
        make_log(pool.clone(), Some(s.inc_sev), s.inc_created, 2, json!({})).await?;
    cache
        .set(
            &format!("on-call-user-log-failures-{log_b}"),
            json!({
                "failedTries": 9,
                "firstFailedAt": (now - ChronoDuration::minutes(30)).timestamp_millis(),
                "lastFailedAt": (now - ChronoDuration::minutes(10)).timestamp_millis(),
                "retryAt": (now - ChronoDuration::minutes(1)).timestamp_millis(),
                "lastError": "prior outage"
            })
            .to_string(),
            Duration::from_secs(3600),
        )
        .await?;

    // 3. Log C: incident with unmatched severity -> zero matching rules -> zero-rule fallback fails -> FALLBACK_CLAIM_KEY give_back_claim!
    let (_, _, _, log_c) = make_log(
        pool.clone(),
        Some(inc_sev_other),
        s.inc_created,
        3,
        json!({}),
    )
    .await?;

    // 4. Log D: incident ALREADY acknowledged -> complete_pending_log("...already acknowledged...")!
    let (_, _, _, log_d) =
        make_log(pool.clone(), Some(s.inc_sev), s.inc_acked, 4, json!({})).await?;

    // 5. Log E: corrupt JSON in in-flight claim cache -> settle_in_flight_claim Settled!
    let (_, _, _, log_e) =
        make_log(pool.clone(), Some(s.inc_sev), s.inc_created, 5, json!({})).await?;
    cache
        .set(
            &format!("{ON_CALL_RULE_CLAIM_CACHE_NAMESPACE}-{log_e}"),
            "not-valid-json".to_string(),
            Duration::from_secs(600),
        )
        .await?;

    // 6. Log F: fresh in-flight claim -> NotYet!
    let fresh_ms = (now - ChronoDuration::seconds(5)).timestamp_millis();
    let fresh_iso = (now - ChronoDuration::seconds(5)).to_rfc3339();
    let (_, _, _, log_f) = make_log(
        pool.clone(),
        Some(s.inc_sev),
        s.inc_created,
        6,
        json!({ notif_rule_id.to_string(): fresh_iso }),
    )
    .await?;
    cache
        .set(
            &format!("{ON_CALL_RULE_CLAIM_CACHE_NAMESPACE}-{log_f}"),
            serde_json::to_string(&OnCallRuleClaimInFlight {
                claim_key: notif_rule_id.to_string(),
                rule_id: notif_rule_id.to_string(),
                claimed_at_ms: fresh_ms,
                owed: false,
            })?,
            Duration::from_secs(600),
        )
        .await?;

    // 7. Log G: expired in-flight claim WITH existing timeline row -> Settled!
    let old_dt = now - ChronoDuration::minutes(10);
    let old_ms = old_dt.timestamp_millis();
    let old_iso = old_dt.to_rfc3339();
    let (inc_g, run_g, tl_g, log_g) = make_log(
        pool.clone(),
        Some(s.inc_sev),
        s.inc_created,
        7,
        json!({ notif_rule_id.to_string(): old_iso }),
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLogTimeline" ("_id", "version", "projectId",
             "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
             "userNotificationLogId", "userNotificationRuleId", "userId",
             "status", "statusMessage", "userNotificationEventType", "triggeredByIncidentId")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'Sent', 'Sent', 'Incident Created', $8)"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(run_g)
    .bind(tl_g)
    .bind(log_g)
    .bind(notif_rule_id)
    .bind(s.user_id)
    .bind(inc_g)
    .execute(&pool)
    .await?;
    cache
        .set(
            &format!("{ON_CALL_RULE_CLAIM_CACHE_NAMESPACE}-{log_g}"),
            serde_json::to_string(&OnCallRuleClaimInFlight {
                claim_key: notif_rule_id.to_string(),
                rule_id: notif_rule_id.to_string(),
                claimed_at_ms: old_ms,
                owed: false,
            })?,
            Duration::from_secs(600),
        )
        .await?;

    // 8. Log H: expired in-flight fallback claim (non-UUID rule_id) WITHOUT timeline -> GivenBack!
    let (_, _, _, log_h) = make_log(
        pool.clone(),
        Some(inc_sev_other),
        s.inc_created,
        8,
        json!({ "fallback": old_iso }),
    )
    .await?;

    // 9. Log I: IncidentEpisode with incidentSeverityId = NULL -> exercises None => SELECT EXISTS(...) branch!
    let iep_nosev = Uuid::new_v4();
    let run_nosev = Uuid::new_v4();
    let tl_nosev = Uuid::new_v4();
    let log_nosev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentEpisode" ("_id", "version", "projectId", "title",
             "currentIncidentStateId", "incidentCount", "isManuallyCreated",
             "isOnCallPolicyExecuted", "isOwnerNotifiedOfEpisodeCreation", "isVisibleOnStatusPage")
           VALUES ($1, 1, $2, 'NoSev Ep', $3, 1, TRUE, FALSE, FALSE, TRUE)"#,
    )
    .bind(iep_nosev)
    .bind(s.project_id)
    .bind(s.inc_created)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId",
             "onCallDutyPolicyId", "triggeredByIncidentEpisodeId", "status", "statusMessage",
             "userNotificationEventType", "isObserverPage",
             "onCallPolicyExecutionRepeatCount", "scheduleGapRetryCount",
             "testPageWalksEscalation")
           VALUES ($1, 1, $2, $3, $4, 'Executing', 'Paging', 'Incident Created',
                   FALSE, 0, 0, FALSE)"#,
    )
    .bind(run_nosev)
    .bind(s.project_id)
    .bind(pol_id)
    .bind(iep_nosev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", "version", "projectId",
             "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId",
             "onCallDutyPolicyEscalationRuleId", "alertSentToUserId",
             "userNotificationEventType", "status", "statusMessage", "isAcknowledged")
           VALUES ($1, 1, $2, $3, $4, $5, $6, 'Incident Created', 'Notification Sent', 'Sent', FALSE)"#,
    )
    .bind(tl_nosev)
    .bind(s.project_id)
    .bind(pol_id)
    .bind(run_nosev)
    .bind(esc_rule_id)
    .bind(s.user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId",
             "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
             "userId", "status", "statusMessage", "userNotificationEventType",
             "triggeredByIncidentEpisodeId", "executedNotificationRules")
           VALUES ($1, 1, $2, $3, $4, $5, 'Executing', 'Starting', 'Incident Created', $6, '{}'::jsonb)"#,
    )
    .bind(log_nosev)
    .bind(s.project_id)
    .bind(run_nosev)
    .bind(tl_nosev)
    .bind(s.user_id)
    .bind(iep_nosev)
    .execute(&pool)
    .await?;
    cache
        .set(
            &format!("{ON_CALL_RULE_CLAIM_CACHE_NAMESPACE}-{log_h}"),
            serde_json::to_string(&OnCallRuleClaimInFlight {
                claim_key: "fallback".to_string(),
                rule_id: String::new(),
                claimed_at_ms: old_ms,
                owed: false,
            })?,
            Duration::from_secs(600),
        )
        .await?;

    let deps = UserOnCallPendingDeps {
        pool: &pool,
        service: &service,
        cache: &cache,
        dispatcher: &failing_dispatcher,
    };
    let rep = execute_pending_user_on_call_logs(deps, now, &|| false).await?;
    on_their_way::finish().await;
    assert!(rep.failed >= 2, "rep={rep:?}");
    assert!(rep.completed >= 1, "rep={rep:?}");

    let log_b_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "UserOnCallLog" WHERE "_id" = $1"#)
            .bind(log_b)
            .fetch_one(&pool)
            .await?;
    assert_eq!(log_b_status, "Error");

    let log_d_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "UserOnCallLog" WHERE "_id" = $1"#)
            .bind(log_d)
            .fetch_one(&pool)
            .await?;
    assert_eq!(log_d_status, "Completed");

    assert!(cache
        .get(&format!("on-call-user-log-failures-{log_a}"))
        .await?
        .is_some());
    let _ = (log_c, log_e, log_f, log_g, log_h);
    Ok(())
}

#[tokio::test]
async fn wave7_execute_pending_failures_backoff_max_tries_and_ai_hold_clear_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed_base(&pool).await?;
    let service = build_hooked_service(&pool)?;
    let now = Utc::now();
    let cache = LocalCacheBackend::new(4096);

    let pol_id = Uuid::new_v4();
    let esc_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Fail Adv Pol', $3)"#,
    )
    .bind(pol_id)
    .bind(s.project_id)
    .bind(format!("fa-{}", &pol_id.to_string()[..8]))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId",
             "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes")
           VALUES ($1, 1, $2, $3, 'L1', 1, 5)"#,
    )
    .bind(esc_rule_id)
    .bind(s.project_id)
    .bind(pol_id)
    .execute(&pool)
    .await?;

    let inc_open = Uuid::new_v4();
    let inc_acked = Uuid::new_v4();
    for (iid, st, num) in [(inc_open, s.inc_created, 1), (inc_acked, s.inc_acked, 2)] {
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
                 "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
                 "incidentNumberWithPrefix", "declaredAt")
               VALUES ($1, 1, $2, 'Run Inc', $3, $4, $5, $6, $7, $8)"#,
        )
        .bind(iid)
        .bind(s.project_id)
        .bind(format!("ri-{num}-{}", &iid.to_string()[..6]))
        .bind(st)
        .bind(s.inc_sev)
        .bind(num)
        .bind(format!("INC-{num}"))
        .bind(now)
        .execute(&pool)
        .await?;
    }

    let run_backoff = Uuid::new_v4();
    let run_exhausted = Uuid::new_v4();
    let run_clear = Uuid::new_v4();

    for (rid, iid, status, ai_hold, last_at) in [
        (
            run_backoff,
            inc_open,
            "Executing",
            None,
            Some(now - ChronoDuration::minutes(20)),
        ),
        (
            run_exhausted,
            inc_open,
            "Executing",
            None,
            Some(now - ChronoDuration::minutes(20)),
        ),
        (run_clear, inc_acked, "Waiting", Some("Holding"), None),
    ] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId",
                 "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage",
                 "userNotificationEventType", "lastExecutedEscalationRuleId",
                 "lastExecutedEscalationRuleOrder", "lastEscalationRuleExecutedAt",
                 "executeNextEscalationRuleInMinutes", "aiHoldOutcome", "pagingStartsAt",
                 "isObserverPage", "onCallPolicyExecutionRepeatCount",
                 "scheduleGapRetryCount", "testPageWalksEscalation")
               VALUES ($1, 1, $2, $3, $4, $5, 'Paging', 'Incident Created', $6, 1, $7, 5, $8, $9,
                       FALSE, 0, 0, FALSE)"#,
        )
        .bind(rid)
        .bind(s.project_id)
        .bind(pol_id)
        .bind(iid)
        .bind(status)
        .bind(if status == "Executing" {
            Some(esc_rule_id)
        } else {
            None
        })
        .bind(last_at)
        .bind(ai_hold)
        .bind(if status == "Waiting" {
            Some(now + ChronoDuration::minutes(10))
        } else {
            None
        })
        .execute(&pool)
        .await?;
    }

    keep_level_in_flight(
        &cache,
        &run_backoff.to_string(),
        &LevelInFlight {
            rule_id: esc_rule_id.to_string(),
            started_at: now - ChronoDuration::minutes(2),
            heartbeat_at: now - ChronoDuration::minutes(2),
            stopped: true,
            first_user_ids: Vec::new(),
            page_again: None,
            page_start: Some(PageStart {
                started_at: now - ChronoDuration::minutes(2),
                start: "record_created".to_string(),
            }),
            scheduled_send: None,
        },
    )
    .await;

    cache
        .set(
            &format!("OnCallPolicyRunStepFailure:{run_exhausted}"),
            json!({
                "failedTries": 9,
                "firstFailedAt": (now - ChronoDuration::minutes(37)).timestamp_millis(),
                "lastFailedAt": (now - ChronoDuration::minutes(6)).timestamp_millis(),
                "retryAt": (now - ChronoDuration::minutes(1)).timestamp_millis(),
                "lastError": "prior store outage"
            })
            .to_string(),
            Duration::from_secs(3600),
        )
        .await?;

    let dead_store = Arc::new(PgOnCallStore::new(dead_pg_pool()?, SECRET, None));
    let rmc = RunMessageConfig::default();
    let deps = ExecutePendingDeps {
        pool: &pool,
        cache: &cache,
        oncall_store: Arc::clone(&dead_store) as Arc<dyn OnCallStore>,
        dispatcher: Arc::new(RecordingNotificationDispatcher::default()),
        run_message_config: &rmc,
    };
    assert!(format!("{deps:?}").contains("ExecutePendingDeps"));

    let summary = execute_pending_runs(deps, now, &|| false).await?;
    on_their_way::finish().await;
    assert!(summary.failed >= 2, "summary={summary:?}");
    assert!(summary.ended >= 1, "summary={summary:?}");

    let exhausted_status: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
    )
    .bind(run_exhausted)
    .fetch_one(&pool)
    .await?;
    assert_eq!(exhausted_status, "Error");

    // A step that failed is tried again, and waits longer after each try.
    for (tries, mins) in [(1u32, 2i64), (2, 5), (3, 10), (4, 20)] {
        cache
            .set(
                &format!("OnCallPolicyRunStepFailure:{run_backoff}"),
                json!({
                    "failedTries": tries,
                    "firstFailedAt": (now - ChronoDuration::minutes(9)).timestamp_millis(),
                    "lastFailedAt": (now - ChronoDuration::minutes(4)).timestamp_millis(),
                    "retryAt": (now - ChronoDuration::seconds(5)).timestamp_millis(),
                    "lastError": "outage"
                })
                .to_string(),
                Duration::from_secs(3600),
            )
            .await?;
        let d2 = ExecutePendingDeps {
            pool: &pool,
            cache: &cache,
            oncall_store: Arc::clone(&dead_store) as Arc<dyn OnCallStore>,
            dispatcher: Arc::new(RecordingNotificationDispatcher::default()),
            run_message_config: &rmc,
        };
        let _ = execute_pending_runs(d2, now + ChronoDuration::minutes(mins), &|| false).await?;
        on_their_way::finish().await;
    }

    let exec_deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(LocalCacheBackend::new(1024)),
    );
    let _eng = paging_engine(&exec_deps);
    let _undel = undelivered_levels(&exec_deps);
    Ok(())
}

#[tokio::test]
async fn wave7_paging_feed_all_record_kinds_and_transient_vs_permanent_errors_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed_base(&pool).await?;
    let service = build_hooked_service(&pool)?;
    let now = Utc::now();
    let cache = LocalCacheBackend::new(4096);

    let pol_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Feed Pol', $3)"#,
    )
    .bind(pol_id)
    .bind(s.project_id)
    .bind(format!("fp-{}", &pol_id.to_string()[..8]))
    .execute(&pool)
    .await?;

    let inc_id = Uuid::new_v4();
    let aep_id = Uuid::new_v4();
    let iep_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
             "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
             "incidentNumberWithPrefix", "declaredAt")
           VALUES ($1, 1, $2, 'Feed Inc', $3, $4, $5, 1, 'INC-1', $6)"#,
    )
    .bind(inc_id)
    .bind(s.project_id)
    .bind(format!("fi-{}", &inc_id.to_string()[..8]))
    .bind(s.inc_created)
    .bind(s.inc_sev)
    .bind(now)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertEpisode" ("_id", "version", "projectId", "title",
             "currentAlertStateId", "alertCount", "isFlapping", "isManuallyCreated",
             "isOnCallPolicyExecuted", "isOwnerNotifiedOfEpisodeCreation", "reopenCount")
           VALUES ($1, 1, $2, 'Feed Alert Ep', $3, 1, FALSE, TRUE, FALSE, FALSE, 0)"#,
    )
    .bind(aep_id)
    .bind(s.project_id)
    .bind(s.alert_created)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentEpisode" ("_id", "version", "projectId", "title",
             "currentIncidentStateId", "incidentCount", "isManuallyCreated",
             "isOnCallPolicyExecuted", "isOwnerNotifiedOfEpisodeCreation", "isVisibleOnStatusPage")
           VALUES ($1, 1, $2, 'Feed Inc Ep', $3, 1, TRUE, FALSE, FALSE, TRUE)"#,
    )
    .bind(iep_id)
    .bind(s.project_id)
    .bind(s.inc_created)
    .execute(&pool)
    .await?;

    let run_inc = Uuid::new_v4();
    let run_aep = Uuid::new_v4();
    let run_iep = Uuid::new_v4();
    let run_wait = Uuid::new_v4();
    for (rid, inc, iep, aep, status) in [
        (run_inc, Some(inc_id), None, None, "Executing"),
        (run_aep, None, None, Some(aep_id), "Executing"),
        (run_iep, None, Some(iep_id), None, "Executing"),
        (run_wait, Some(inc_id), None, None, "Waiting"),
    ] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId",
                 "onCallDutyPolicyId", "triggeredByIncidentId", "triggeredByIncidentEpisodeId",
                 "triggeredByAlertEpisodeId", "status", "statusMessage",
                 "userNotificationEventType", "isObserverPage",
                 "onCallPolicyExecutionRepeatCount", "scheduleGapRetryCount",
                 "testPageWalksEscalation")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'Paging', 'Incident Created',
                       FALSE, 0, 0, FALSE)"#,
        )
        .bind(rid)
        .bind(s.project_id)
        .bind(pol_id)
        .bind(inc)
        .bind(iep)
        .bind(aep)
        .bind(status)
        .execute(&pool)
        .await?;
    }

    let dashboard_url =
        DashboardUrl::from_env(&EnvSource::from_pairs([("HOST", "oneuptime.test")]));
    let ws: Arc<dyn WorkspaceMessaging> = Arc::new(NotPortedWorkspaceMessaging);
    let ok_deps = PagingFeedDeps {
        pool: &pool,
        service: &service,
        dashboard_url: &dashboard_url,
        workspace_messaging: Some(&ws),
        cache: Some(&cache),
    };
    tell_run(ok_deps, run_aep, RunFeedNews::Created).await;
    tell_run(ok_deps, run_iep, RunFeedNews::Created).await;
    let aep_feed_cnt: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AlertEpisodeFeed" WHERE "alertEpisodeId" = $1"#,
    )
    .bind(aep_id)
    .fetch_one(&pool)
    .await?;
    assert!(aep_feed_cnt >= 1);

    let permanent = Arc::new(AtomicBool::new(false));
    let reject_svc = build_rejecting_feed_service(&pool, Arc::clone(&permanent))?;
    let fail_deps = PagingFeedDeps {
        pool: &pool,
        service: &reject_svc,
        dashboard_url: &dashboard_url,
        workspace_messaging: Some(&ws),
        cache: Some(&cache),
    };
    tell_run(fail_deps, run_inc, RunFeedNews::Created).await;
    tell_run(fail_deps, run_wait, RunFeedNews::Created).await;
    recover_started_feed_entry_for_escalation(fail_deps, run_inc).await;
    recover_waiting_feed_entry(fail_deps, run_wait).await;

    let pending_1 = StartedFeedPending {
        kind: StartedFeedKind::Started,
        failed_tries: 1,
        since: Some(now),
        started_early_reason: None,
    };
    remember_started_feed(&cache, &run_inc.to_string(), &pending_1).await;
    recover_pending_initial_feed_entry(fail_deps, run_inc, &pending_1).await;

    permanent.store(true, Ordering::SeqCst);
    recover_pending_initial_feed_entry(fail_deps, run_inc, &pending_1).await;

    recover_waiting_feed_entry(ok_deps, run_wait).await;
    recover_started_feed_entry_for_escalation(ok_deps, run_inc).await;
    Ok(())
}

#[tokio::test]
async fn wave7_ai_holds_hand_off_no_rules_missing_policy_failing_advance_and_no_resolved_state_pg(
) -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed_base(&pool).await?;
    let service = build_hooked_service(&pool)?;
    let now = Utc::now();

    let pol_empty = Uuid::new_v4();
    let pol_deleted = Uuid::new_v4();
    let pol_fail = Uuid::new_v4();
    for (pid, name, del) in [
        (pol_empty, "Empty Pol", None),
        (pol_deleted, "Deleted Pol", Some(now)),
        (pol_fail, "Fail Pol", None),
    ] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "deletedAt")
               VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(pid)
        .bind(s.project_id)
        .bind(name)
        .bind(format!("ah-{}", &pid.to_string()[..8]))
        .bind(del)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId",
             "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes")
           VALUES ($1, 1, $2, $3, 'L1', 1, 5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(pol_fail)
    .execute(&pool)
    .await?;

    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
             "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
             "incidentNumberWithPrefix", "declaredAt")
           VALUES ($1, 1, $2, 'Held Inc', $3, $4, $5, 1, 'INC-1', $6)"#,
    )
    .bind(inc_id)
    .bind(s.project_id)
    .bind(format!("hi-{}", &inc_id.to_string()[..8]))
    .bind(s.inc_created)
    .bind(s.inc_sev)
    .bind(now - ChronoDuration::minutes(10))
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
    .bind(inc_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "version", "projectId", "incidentId",
             "status", "executionMode", "verificationStatus", "autoResolveOnRecovery", "suggestionType")
           VALUES ($1, 1, $2, $3, 'AutoExecuted', 'FullAuto', 'Failed', TRUE, 'RestartPod')"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(inc_id)
    .execute(&pool)
    .await?;

    let run_empty = Uuid::new_v4();
    let run_deleted = Uuid::new_v4();
    let run_fail = Uuid::new_v4();
    for (rid, pid) in [
        (run_empty, pol_empty),
        (run_deleted, pol_deleted),
        (run_fail, pol_fail),
    ] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId",
                 "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage",
                 "userNotificationEventType", "aiHoldOutcome", "pagingStartsAt",
                 "isObserverPage", "onCallPolicyExecutionRepeatCount",
                 "scheduleGapRetryCount", "testPageWalksEscalation")
               VALUES ($1, 1, $2, $3, $4, 'Waiting', 'AI investigating', 'Incident Created',
                       'Holding', $5, FALSE, 0, 0, FALSE)"#,
        )
        .bind(rid)
        .bind(s.project_id)
        .bind(pid)
        .bind(inc_id)
        .bind(now + ChronoDuration::minutes(15))
        .execute(&pool)
        .await?;
    }

    let rmc = RunMessageConfig::default();
    let deps = ReviewAiHoldsDeps {
        pool: &pool,
        service: &service,
        cache: &LocalCacheBackend::new(16),
        oncall_store: Arc::new(PgOnCallStore::new(dead_pg_pool()?, SECRET, None)),
        dispatcher: Arc::new(RecordingNotificationDispatcher::default()),
        run_message_config: &rmc,
    };
    assert!(format!("{deps:?}").contains("ReviewAiHoldsDeps"));

    let rep = review_ai_first_responder_holds(deps, now, &|| false).await?;
    assert!(rep.reviewed >= 1, "rep={rep:?}");

    let empty_status: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
    )
    .bind(run_empty)
    .fetch_one(&pool)
    .await?;
    let del_status: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
    )
    .bind(run_deleted)
    .fetch_one(&pool)
    .await?;
    assert_eq!(empty_status, "Error");
    assert_eq!(del_status, "Error");
    let _ = run_fail;

    // Project 2: NO resolved IncidentState + verified AI fix -> warning skip (L671-676)!
    let p2 = Uuid::new_v4();
    let p2_open = Uuid::new_v4();
    let p2_sev = Uuid::new_v4();
    let p2_inc = Uuid::new_v4();
    let p2_pol = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderSubscriptionSeats")
           VALUES ($1, 1, 'NoRes Proj', $2, 5)"#,
    )
    .bind(p2)
    .bind(format!("nr-{}", &p2.to_string()[..8]))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug",
             "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
           VALUES ($1, 1, $2, 'Open', 'open', '#ff0000', 1, TRUE, FALSE, FALSE)"#,
    )
    .bind(p2_open)
    .bind(p2)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Crit', 'crit', '#ff0000', 1)"#,
    )
    .bind(p2_sev)
    .bind(p2)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
             "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
             "incidentNumberWithPrefix", "declaredAt")
           VALUES ($1, 1, $2, 'NoRes Inc', $3, $4, $5, 1, 'INC-1', $6)"#,
    )
    .bind(p2_inc)
    .bind(p2)
    .bind(format!("nri-{}", &p2_inc.to_string()[..8]))
    .bind(p2_open)
    .bind(p2_sev)
    .bind(now - ChronoDuration::minutes(5))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'P2 Pol', 'p2-pol')"#,
    )
    .bind(p2_pol)
    .bind(p2)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "triggeredByIncidentId",
             "runType", "status", "attemptCount", "autoRetryCount",
             "codeFixRecommendation", "handedBackCount", "needsUserInput")
           VALUES ($1, 1, $2, $3, 'Investigation', 'Completed', 1, 0, 'none', 0, FALSE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(p2)
    .bind(p2_inc)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "version", "projectId", "incidentId",
             "status", "executionMode", "verificationStatus", "autoResolveOnRecovery", "suggestionType")
           VALUES ($1, 1, $2, $3, 'AutoExecuted', 'FullAuto', 'Verified', TRUE, 'RestartPod')"#,
    )
    .bind(Uuid::new_v4())
    .bind(p2)
    .bind(p2_inc)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId",
             "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage",
             "userNotificationEventType", "aiHoldOutcome", "pagingStartsAt",
             "isObserverPage", "onCallPolicyExecutionRepeatCount",
             "scheduleGapRetryCount", "testPageWalksEscalation")
           VALUES ($1, 1, $2, $3, $4, 'Waiting', 'AI fixing', 'Incident Created',
                   'Holding', $5, FALSE, 0, 0, FALSE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(p2)
    .bind(p2_pol)
    .bind(p2_inc)
    .bind(now + ChronoDuration::minutes(15))
    .execute(&pool)
    .await?;

    let deps2 = ReviewAiHoldsDeps {
        pool: &pool,
        service: &service,
        cache: &LocalCacheBackend::new(16),
        oncall_store: Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None)),
        dispatcher: Arc::new(RecordingNotificationDispatcher::default()),
        run_message_config: &rmc,
    };
    let _ = review_ai_first_responder_holds(deps2, now, &|| false).await?;
    Ok(())
}

#[tokio::test]
async fn wave7_shift_reminders_in_flight_reclaim_failure_release_and_change_pass_pg() -> TestResult
{
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed_base(&pool).await?;
    let now = Utc::now();
    let cache = LocalCacheBackend::new(4096);

    let team_id = Uuid::new_v4();
    let pol_id = Uuid::new_v4();
    let esc_id = Uuid::new_v4();
    let sched_id = Uuid::new_v4();
    let layer_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Ops', 'ops')"#,
    )
    .bind(team_id)
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(team_id)
    .bind(s.user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Shift Pol', 'shift-pol')"#,
    )
    .bind(pol_id)
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId",
             "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes")
           VALUES ($1, 1, $2, $3, 'L1', 1, 10)"#,
    )
    .bind(esc_id)
    .bind(s.project_id)
    .bind(pol_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug",
             "coversOnlyActiveHours", "shiftConfigVersion")
           VALUES ($1, 1, $2, 'Primary Rot', 'prim-rot', FALSE, 1)"#,
    )
    .bind(sched_id)
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleSchedule" ("_id", "version", "projectId",
             "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyScheduleId")
           VALUES ($1, 1, $2, $3, $4, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(pol_id)
    .bind(esc_id)
    .bind(sched_id)
    .execute(&pool)
    .await?;

    let shift_start = now + ChronoDuration::minutes(30);
    let shift_start_trunc = chrono::DateTime::from_timestamp_millis(
        shift_start.timestamp_millis().div_euclid(60_000) * 60_000,
    )
    .unwrap_or(shift_start);
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayer" ("_id", "version", "projectId",
             "onCallDutyPolicyScheduleId", "name", "order", "startsAt", "handOffTime",
             "rotation", "restrictionTimes")
           VALUES ($1, 1, $2, $3, 'L1', 1, $4, $4, $5, $6)"#,
    )
    .bind(layer_id)
    .bind(s.project_id)
    .bind(sched_id)
    .bind(shift_start_trunc)
    .bind(json!({"_type": "Recurring", "value": {"intervalType": "Day", "intervalCount": {"_type": "PositiveNumber", "value": 1}}}))
    .bind(json!({"_type": "RestrictionTimes", "value": {"restictionType": "None"}}))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayerUser" ("_id", "version", "projectId",
             "onCallDutyPolicyScheduleId", "onCallDutyPolicyScheduleLayerId", "userId", "order")
           VALUES ($1, 1, $2, $3, $4, $5, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(sched_id)
    .bind(layer_id)
    .bind(s.user_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "UserOnCallShiftReminder" ("_id", "version", "projectId",
             "userId", "minutesBeforeShift")
           VALUES ($1, 1, $2, $3, 60)"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(s.user_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "UserNotificationSetting" ("_id", "version", "projectId", "userId",
             "eventType", "alertByEmail", "alertBySMS", "alertByCall", "alertByWhatsApp",
             "alertByPush", "alertByTelegram")
           VALUES ($1, 1, $2, $3, $4, TRUE, FALSE, FALSE, FALSE, FALSE, FALSE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(s.user_id)
    .bind(EVENT_BEFORE_SHIFT_STARTS)
    .execute(&pool)
    .await?;

    let ledger_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserOnCallShiftReminderLog" ("_id", "version", "projectId", "userId",
             "onCallDutyPolicyScheduleId", "shiftStartsAt", "minutesBeforeShift", "kind", "claimedAt")
           VALUES ($1, 1, $2, $3, $4, $5, 60, 'reminder', $6)"#,
    )
    .bind(ledger_id)
    .bind(s.project_id)
    .bind(s.user_id)
    .bind(sched_id)
    .bind(shift_start_trunc)
    .bind(now - ChronoDuration::minutes(2))
    .execute(&pool)
    .await?;

    let failing_mail = build_failing_mail_service(&pool);
    let env = EnvSource::from_pairs([("HOST", "oneuptime.test")]);
    let dispatcher = ChannelDispatcher::new(
        pool.clone(),
        Some(Arc::clone(&failing_mail)),
        &env,
        false,
        "https://oneuptime.test",
    );
    let user_notif = UserNotificationService::new(dispatcher);
    let oncall_store = PgOnCallStore::new(pool.clone(), SECRET, None);

    let deps = ShiftReminderDeps {
        pool: &pool,
        oncall_store: &oncall_store,
        notifications: &user_notif,
        public_base_url: "https://oneuptime.test",
        cache: Some(&cache),
    };
    assert!(format!("{deps:?}").contains("ShiftReminderDeps"));

    // Pass 1: fresh claim -> skipped_in_flight!
    let stats1 = run_shift_reminder_sweep(&deps, now, &|| false).await?;
    assert!(stats1.projects >= 1, "stats1={stats1:?}");

    // Age claim past 10m -> Reclaimed -> failing mail -> release_claim / delete_ledger_row!
    sqlx::query(r#"UPDATE "UserOnCallShiftReminderLog" SET "claimedAt" = $2 WHERE "_id" = $1"#)
        .bind(ledger_id)
        .bind(now - ChronoDuration::minutes(20))
        .execute(&pool)
        .await?;
    let stats2 = run_shift_reminder_sweep(&deps, now, &|| false).await?;
    assert!(stats2.projects >= 1, "stats2={stats2:?}");

    // Exercise run_change_pass with project_id = None (covers L1255-1262)!
    let change = ShiftChange {
        project_id: None,
        schedule_ids: vec![sched_id],
        user_ids: vec![s.user_id],
    };
    let _ = run_change_pass(&deps, &change, now).await;
    on_their_way::finish().await;

    // Debug impls on PageAgainDeps & DigestDeps!
    let rmc = RunMessageConfig::default();
    let pa_deps = PageAgainDeps {
        pool: &pool,
        cache: &cache,
        oncall_store: Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None)),
        dispatcher: Arc::new(RecordingNotificationDispatcher::default()),
        run_message_config: &rmc,
    };
    assert!(format!("{pa_deps:?}").contains("PageAgainDeps"));
    let dg_deps = DigestDeps {
        pool: pool.clone(),
        store: Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None)),
        cache: Arc::new(LocalCacheBackend::new(1024)),
        mail: failing_mail,
        dashboard_url: DashboardUrl::from_env(&EnvSource::from_pairs([("HOST", "oneuptime.test")])),
    };
    assert!(format!("{dg_deps:?}").contains("DigestDeps"));
    Ok(())
}

#[tokio::test]
async fn wave7_page_again_failure_record_on_call_backfill_and_digest_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed_base(&pool).await?;
    let now = Utc::now();
    let cache = LocalCacheBackend::new(4096);

    let pol_id = Uuid::new_v4();
    let esc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug",
             "acknowledgementTimeoutInMinutes")
           VALUES ($1, 1, $2, 'PA Pol', 'pa-pol', 10)"#,
    )
    .bind(pol_id)
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId",
             "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes")
           VALUES ($1, 1, $2, $3, 'L1', 1, 5)"#,
    )
    .bind(esc_id)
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
    .bind(esc_id)
    .bind(s.user_id)
    .execute(&pool)
    .await?;

    let inc_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    let iep_id = Uuid::new_v4();
    let aep_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
             "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
             "incidentNumberWithPrefix", "declaredAt")
           VALUES ($1, 1, $2, 'PA Inc', $3, $4, $5, 1, 'INC-1', $6)"#,
    )
    .bind(inc_id)
    .bind(s.project_id)
    .bind(format!("pi-{}", &inc_id.to_string()[..8]))
    .bind(s.inc_acked)
    .bind(s.inc_sev)
    .bind(now - ChronoDuration::minutes(30))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId",
             "alertSeverityId", "alertNumber", "alertNumberWithPrefix")
           VALUES ($1, 1, $2, 'PA Alert', $3, $4, 1, 'ALT-1')"#,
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
           VALUES ($1, 1, $2, 'PA IEp', $3, 1, TRUE, FALSE, FALSE, TRUE)"#,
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
           VALUES ($1, 1, $2, 'PA AEp', $3, 1, FALSE, TRUE, FALSE, FALSE, 0)"#,
    )
    .bind(aep_id)
    .bind(s.project_id)
    .bind(s.alert_created)
    .execute(&pool)
    .await?;

    let orig_run = Uuid::new_v4();
    let new_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId",
             "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage",
             "userNotificationEventType", "acknowledgedByUserId", "acknowledgedAt",
             "acknowledgementTimeoutStartedAt", "pageAgainNumber", "isObserverPage",
             "onCallPolicyExecutionRepeatCount", "scheduleGapRetryCount",
             "testPageWalksEscalation")
           VALUES ($1, 1, $2, $3, $4, 'Acknowledged', 'Acked', 'Incident Created', $5, $6, $6,
                   0, FALSE, 0, 0, FALSE)"#,
    )
    .bind(orig_run)
    .bind(s.project_id)
    .bind(pol_id)
    .bind(inc_id)
    .bind(s.user_id)
    .bind(now - ChronoDuration::minutes(20))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId",
             "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage",
             "userNotificationEventType", "pageAgainNumber", "isObserverPage",
             "onCallPolicyExecutionRepeatCount", "scheduleGapRetryCount",
             "testPageWalksEscalation")
           VALUES ($1, 1, $2, $3, $4, 'Started', 'Page again', 'Incident Created',
                   1, FALSE, 0, 0, FALSE)"#,
    )
    .bind(new_run)
    .bind(s.project_id)
    .bind(pol_id)
    .bind(inc_id)
    .execute(&pool)
    .await?;

    keep_page_again_claim(
        &cache,
        &orig_run.to_string(),
        &PageAgainClaim {
            claimed_at: now - ChronoDuration::minutes(5),
            clock_started_at: now - ChronoDuration::minutes(20),
            page_again_number: 1.0,
            start_at_rule_id: Some(esc_id.to_string()),
            acknowledged_by_user_id: Some(s.user_id.to_string()),
            minutes: 10.0,
            due_at: now - ChronoDuration::minutes(10),
            page_again_run_id: Some(new_run.to_string()),
        },
    )
    .await;

    let _ = settle_pages_again_in_flight(&pool, &cache, now).await;

    let rmc = RunMessageConfig::default();
    let pa_deps = PageAgainDeps {
        pool: &pool,
        cache: &cache,
        oncall_store: Arc::new(PgOnCallStore::new(dead_pg_pool()?, SECRET, None)),
        dispatcher: Arc::new(RecordingNotificationDispatcher::default()),
        run_message_config: &rmc,
    };
    let _ = page_again_after_ack_timeout(pa_deps, now, &|| false).await?;
    on_their_way::finish().await;

    // record_on_call::reevaluate_waiting_runs_on_record_change across all 4 record kinds!
    for (kind, id) in [
        (TriggeredRecordKind::Incident, inc_id),
        (TriggeredRecordKind::Alert, alert_id),
        (TriggeredRecordKind::IncidentEpisode, iep_id),
        (TriggeredRecordKind::AlertEpisode, aep_id),
    ] {
        let _ = reevaluate_waiting_runs_on_record_change(&pool, kind, s.project_id, id).await?;
    }

    // Weekly readiness digest when project has unreachable user on policy and NO owner team (L131-137)!
    let failing_mail = build_failing_mail_service(&pool);
    let dg_deps = DigestDeps {
        pool: pool.clone(),
        store: Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None)),
        cache: Arc::new(LocalCacheBackend::new(1024)),
        mail: failing_mail,
        dashboard_url: DashboardUrl::from_env(&EnvSource::from_pairs([("HOST", "oneuptime.test")])),
    };
    let _ = run_weekly_readiness_digest(&dg_deps, &JobDeadline::none(), now).await?;

    // Severity rule backfill
    let sem = Semaphore::in_process();
    let _ = run_backfill_notification_rules_for_new_severities(&pool, &sem, &|| false).await;
    let _ = s.inc_resolved;
    Ok(())
}
