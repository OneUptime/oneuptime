//! The on-call policy run jobs as the worker runs them: each an executor of `ou-workers`'
//! catalog job of Node's name, reading and writing through the worker's stores
//! ([`ExecutorDeps`]). The server puts them on its executors with [`register_executors`].

use crate::escalation::EscalationEngine;
use crate::live_notifications::{parse_calendar_read_error, LiveNotificationDispatcher};
use crate::paging_feed::PagingFeed;
use crate::pg::{PgOnCallStore, PgTwilioAccounts, ServerTwilioEnvironment};
use crate::policy_runs::ai_holds::{
    review_ai_first_responder_holds, ReviewAiHoldsDeps, REVIEW_AI_FIRST_RESPONDER_HOLDS,
};
use crate::policy_runs::chat_people::PolicyChannels;
use crate::policy_runs::execute_pending::{
    execute_pending_runs, ExecutePendingDeps, EXECUTE_PENDING_EXECUTIONS,
};
use crate::policy_runs::handoff_posts;
use crate::policy_runs::joined_and_left::{read_news_of_joining, read_news_of_leaving};
use crate::policy_runs::page_again::{
    page_again_after_ack_timeout, PageAgainDeps, PAGE_AGAIN_AFTER_ACK_TIMEOUT,
};
use crate::policy_runs::policy_notices::{self, TELL_ADDED_OR_REMOVED_JOB};
use crate::policy_runs::run_message::RunMessageConfig;
use crate::policy_runs::schedule_handoff::HandoffDeps;
use crate::policy_runs::schedule_roster::{
    run_refresh_handoff_time, run_tell_layer_changes,
    BACKFILL_NOTIFICATION_RULES_FOR_NEW_SEVERITIES, REFRESH_HANDOFF_TIME, SEND_SHIFT_REMINDERS,
    TELL_LAYER_CHANGES,
};
use crate::policy_runs::severity_rule_backfill::run_backfill_notification_rules_for_new_severities;
use crate::policy_runs::shift_reminders::{run_shift_reminder_sweep, ShiftReminderDeps};
use crate::policy_runs::stuck::{settle_stuck_runs, StuckRunsDeps, TIMEOUT_STUCK_EXECUTIONS};
use crate::policy_runs::undelivered_level::UndeliveredLevels;
use crate::policy_runs::user_on_call_pending::{
    execute_pending_user_on_call_logs, run_stuck_notification_check, UserOnCallPendingDeps,
    USER_ON_CALL_EXECUTE_PENDING, USER_ON_CALL_SETTLE_STUCK_TIMELINES,
};
use crate::readiness::digest::{run_weekly_readiness_digest, DigestDeps, WEEKLY_READINESS_DIGEST};
use crate::state::{HolidayCalendarRecord, NotificationDispatcher, OnCallStore, SystemClock};
use crate::twilio::TwilioAccountSource;
use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_auth::joined_and_left::{MemberJoined, MembersLeft, MEMBERS_LEFT_JOB, MEMBER_JOINED_JOB};
use ou_auth::member_set_up::{NewMember, SET_UP_JOB};
use ou_auth::way_to_be_paged::{WayToBePaged, GIVE_RULES_JOB};
use ou_cache::redis_semaphore::Semaphore;
use ou_crypto::decrypt_with_rotation;
use ou_jobs::PgJobQueue;
use ou_model_hooks::schedules_due::{leave_due, OFF_ON_CALENDARS};
use ou_model_hooks::DashboardUrl;
use ou_notifications::messaging_push::ExpoPushClient;
use ou_workers::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobKind, JobSpec,
};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::failed;
use ou_workers::queues::QueueName;
use ou_workers::user_notifications::UserNotificationService;
use ou_workers::ExecutorDeps;
use serde::Deserialize as _;
use sha2::{Digest, Sha256};
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

const EXPO_PUSH_SEND_URL: &str = "https://exp.host/--/api/v2/push/send";
const EXPO_PUSH_RECEIPTS_URL: &str = "https://exp.host/--/api/v2/push/getReceipts";
const HOLIDAY_CALENDAR_BATCH: i64 = 20;
const HOLIDAY_CALENDAR_LEASE_MINUTES: i64 = 5;
const HOLIDAY_CALENDAR_SUCCESS_HOURS: i64 = 24;
const HOLIDAY_CALENDAR_RETRY_MINUTES: i64 = 60;

/// A calendar holiday's name, as Node's `HolidayCalendarUtil.fromCalendarEvents` names it:
/// its title, trimmed, at most 100 characters, or "Holiday".
fn holiday_name(title: Option<&str>) -> String {
    let name: String = title.unwrap_or_default().trim().chars().take(100).collect();
    let name = name.trim();
    if name.is_empty() {
        "Holiday".to_owned()
    } else {
        name.to_owned()
    }
}

/// What a read kept, as Node's `HolidayCalendarRefresher.getContentDigest` hashes it: each
/// holiday's `startsOn|endsOn|name` on a line of its own, in order, SHA-256 in hex.
fn holidays_digest(holidays: &[(String, String, String)]) -> String {
    let mut hash = Sha256::new();
    for (starts_on, ends_on, name) in holidays {
        hash.update(format!("{starts_on}|{ends_on}|{name}\n").as_bytes());
    }
    hex::encode(hash.finalize())
}

/// Job name for refreshing on-call holiday calendars from linked ICS URLs (`#14089`).
pub const REFRESH_HOLIDAY_CALENDARS: &str = "OnCallDutySchedule:RefreshHolidayCalendars";

/// The jobs of on-call policies that Node's catalog does not have. The first three tell people
/// which policies page them; the others see to it that a page can reach somebody at all.
static JOBS_NODE_DID_NOT_HAVE: [JobSpec; 5] = [
    of_people(TELL_ADDED_OR_REMOVED_JOB),
    of_people(MEMBER_JOINED_JOB),
    of_people(MEMBERS_LEFT_JOB),
    of_people(SET_UP_JOB),
    of_people(GIVE_RULES_JOB),
];

/// A job about the people whom policies page, when something queues it.
const fn of_people(name: &'static str) -> JobSpec {
    JobSpec {
        name,
        domain: JobDomain::OnCallDuty,
        kind: JobKind::OneOff,
        queue: QueueName::Worker,
        timeout_ms: 300_000,
        allow_overlap: false,
        is_enterprise: false,
    }
}

/// Puts every on-call policy run job this crate runs on the worker's executors, reading and
/// writing through `deps` (`#14051`):
/// - `OnCallDutyPolicyExecutionLog:TimeoutStuckExecutions`
/// - `OnCallDutyPolicyExecutionLog:ExecutePendingExecutions`
/// - `OnCallDutyPolicyExecutionLog:PageAgainAfterAcknowledgementTimeout`
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(
        TIMEOUT_STUCK_EXECUTIONS,
        Arc::new(TimeoutStuckExecutions { deps: deps.clone() }),
    );
    registry.register_job(
        EXECUTE_PENDING_EXECUTIONS,
        Arc::new(ExecutePendingExecutions { deps: deps.clone() }),
    );
    registry.register_job(
        PAGE_AGAIN_AFTER_ACK_TIMEOUT,
        Arc::new(PageAgainAfterAcknowledgementTimeout { deps: deps.clone() }),
    );
    registry.register_job(
        USER_ON_CALL_EXECUTE_PENDING,
        Arc::new(UserOnCallExecutePending { deps: deps.clone() }),
    );
    registry.register_job(
        USER_ON_CALL_SETTLE_STUCK_TIMELINES,
        Arc::new(UserOnCallSettleStuckTimelines { deps: deps.clone() }),
    );
    registry.register_job(
        REVIEW_AI_FIRST_RESPONDER_HOLDS,
        Arc::new(ReviewAiFirstResponderHolds { deps: deps.clone() }),
    );
    registry.register_job(
        REFRESH_HOLIDAY_CALENDARS,
        Arc::new(RefreshHolidayCalendars { deps: deps.clone() }),
    );
    registry.register_job(
        REFRESH_HANDOFF_TIME,
        Arc::new(RefreshHandoffTime { deps: deps.clone() }),
    );
    registry.register_job(
        SEND_SHIFT_REMINDERS,
        Arc::new(SendShiftReminders { deps: deps.clone() }),
    );
    registry.register_job(
        TELL_LAYER_CHANGES,
        Arc::new(TellLayerChanges { deps: deps.clone() }),
    );
    registry.register_job(
        BACKFILL_NOTIFICATION_RULES_FOR_NEW_SEVERITIES,
        Arc::new(BackfillNotificationRulesForNewSeverities { deps: deps.clone() }),
    );
    registry.register_job(
        WEEKLY_READINESS_DIGEST,
        Arc::new(WeeklyReadinessDigest { deps: deps.clone() }),
    );
    for job in &JOBS_NODE_DID_NOT_HAVE {
        let deps = deps.clone();
        let executor: Arc<dyn DomainJobExecutor> = match job.name {
            SET_UP_JOB => Arc::new(SetUpWhoJoined { deps }),
            GIVE_RULES_JOB => Arc::new(GiveDefaultRules { deps }),
            _ => Arc::new(TellWhomPoliciesPage { deps }),
        };
        registry.register_job(job.name, executor);
    }
    registry.register_extra_jobs(&JOBS_NODE_DID_NOT_HAVE);
}

fn build_live_dispatcher(deps: &ExecutorDeps) -> LiveNotificationDispatcher {
    let secret = deps.env.encryption_secret_or_default();
    let previous = deps.env.previous_encryption_secret();
    let twilio_vars: Vec<(String, String)> = [
        "GLOBAL_TWILIO_ACCOUNT_SID",
        "GLOBAL_TWILIO_AUTH_TOKEN",
        "GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER",
        "GLOBAL_TWILIO_SECONDARY_PHONE_NUMBERS",
        "GLOBAL_TWILIO_SMS_PHONE_NUMBERS",
        "GLOBAL_TWILIO_USED_FOR",
    ]
    .iter()
    .filter_map(|name| {
        deps.env
            .get_non_empty(name)
            .map(|val| ((*name).to_string(), val))
    })
    .collect();
    let twilio_accounts: Arc<dyn TwilioAccountSource> = Arc::new(PgTwilioAccounts::new(
        deps.pool.clone(),
        secret.clone(),
        previous.clone(),
        ServerTwilioEnvironment::from_vars(twilio_vars),
    ));
    let mut dispatcher = LiveNotificationDispatcher::new(
        deps.pool.clone(),
        Some(deps.effective_mail_service()),
        twilio_accounts,
        secret.clone(),
        previous,
    )
    .with_billing_enabled(deps.billing_enabled)
    .with_public_base_url(deps.public_base_url())
    .with_env((*deps.env).clone())
    .with_cache(Arc::clone(&deps.cache))
    .with_paging_feed(paging_feed_of(deps))
    .with_enterprise_features(Arc::clone(&deps.enterprise_features))
    .with_workspace_messaging(Arc::clone(&deps.workspace_messaging));
    // Signing key is resolved by LiveNotificationDispatcher from PostgreSQL
    // `InstanceTokenSigningKey` or `ENCRYPTION_SECRET` (never a separate env var).
    if let Some(token) = deps.env.get_non_empty("EXPO_ACCESS_TOKEN") {
        dispatcher = dispatcher.with_expo_push_client(ExpoPushClient::new(
            EXPO_PUSH_SEND_URL,
            EXPO_PUSH_RECEIPTS_URL,
            Some(token),
        ));
    }
    dispatcher
}

/// What the worker draws the messages of runs with.
fn run_message_config_of(deps: &ExecutorDeps) -> RunMessageConfig {
    RunMessageConfig {
        messaging: Some(Arc::clone(&deps.workspace_messaging)),
        dashboard_url: DashboardUrl::from_env(&deps.env),
    }
}

/// What the worker's paging statements tell of the steps and notifications they write
/// ([`crate::paging_feed`]): through the worker's records' service, with its hooks.
pub(crate) fn paging_feed_of(deps: &ExecutorDeps) -> PagingFeed {
    PagingFeed::new(
        deps.pool.clone(),
        Arc::clone(&deps.service),
        DashboardUrl::from_env(&deps.env),
    )
    .with_workspace_messaging(Arc::clone(&deps.workspace_messaging))
    .with_cache(Arc::clone(&deps.cache))
}

fn build_worker_paging_runtime(
    deps: &ExecutorDeps,
) -> (
    Arc<dyn OnCallStore>,
    Arc<dyn NotificationDispatcher>,
    RunMessageConfig,
) {
    let secret = deps.env.encryption_secret_or_default();
    let previous = deps.env.previous_encryption_secret();
    let dispatcher = build_live_dispatcher(deps);
    let oncall_store: Arc<dyn OnCallStore> = Arc::new(
        PgOnCallStore::new(deps.pool.clone(), secret, previous)
            .with_paging_feed(paging_feed_of(deps))
            .with_enterprise_features(Arc::clone(&deps.enterprise_features)),
    );
    (
        oncall_store,
        Arc::new(dispatcher),
        run_message_config_of(deps),
    )
}

/// The escalation engine paging as the worker's jobs page - through the worker's on-call store
/// and the live dispatcher, which reaches each person through their notification rules - on the
/// clock of the server. What a direct page outside the run jobs starts on
/// ([`EscalationEngine::start_direct_page`]): a workflow's Page step, the automatic security
/// response's page of a project's security owners.
pub fn paging_engine(deps: &ExecutorDeps) -> EscalationEngine {
    let (oncall_store, dispatcher, _) = build_worker_paging_runtime(deps);
    EscalationEngine::new(oncall_store, dispatcher, Arc::new(SystemClock))
        .with_cache(Arc::clone(&deps.cache))
}

/// What moves a run on from a level whose every page was reported undelivered, paging as the
/// worker's jobs page.
pub fn undelivered_levels(deps: &ExecutorDeps) -> UndeliveredLevels {
    let (oncall_store, dispatcher, run_messages) = build_worker_paging_runtime(deps);
    UndeliveredLevels::new(
        deps.pool.clone(),
        Arc::clone(&deps.cache),
        oncall_store,
        dispatcher,
        run_messages,
    )
}

/// Runs `OnCallDutyPolicyExecutionLog:TimeoutStuckExecutions` ([`settle_stuck_runs`]) until the
/// run's deadline.
#[derive(Debug)]
struct TimeoutStuckExecutions {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for TimeoutStuckExecutions {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let run_message_config = run_message_config_of(&self.deps);
        let deps = StuckRunsDeps {
            pool: &self.deps.pool,
            service: &self.deps.service,
            cache: self.deps.cache.as_ref(),
            run_message_config: &run_message_config,
        };
        let deadline = ctx.deadline.clone();
        let has_passed = move || deadline.has_passed();
        let settled = settle_stuck_runs(deps, Utc::now(), &has_passed)
            .await
            .map_err(failed)?;
        Ok(JobExecutionResult {
            records_processed: settled.total(),
            summary: format!(
                "{TIMEOUT_STUCK_EXECUTIONS}: {} handed to their escalation, {} ended, {} moved on",
                settled.handed_over, settled.ended, settled.moved_on
            ),
        })
    }
}

/// Runs `OnCallDutyPolicyExecutionLog:ExecutePendingExecutions` ([`execute_pending_runs`]) until
/// the run's deadline.
#[derive(Debug)]
struct ExecutePendingExecutions {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for ExecutePendingExecutions {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let (oncall_store, dispatcher, run_message_config) =
            build_worker_paging_runtime(&self.deps);
        let deps = ExecutePendingDeps {
            pool: &self.deps.pool,
            cache: self.deps.cache.as_ref(),
            oncall_store,
            dispatcher,
            run_message_config: &run_message_config,
        };
        let deadline = ctx.deadline.clone();
        let has_passed = move || deadline.has_passed();
        let report = execute_pending_runs(deps, Utc::now(), &has_passed)
            .await
            .map_err(failed)?;
        Ok(JobExecutionResult {
            records_processed: report.processed(),
            summary: format!(
                "{EXECUTE_PENDING_EXECUTIONS}: {} advanced, {} ended, {} skipped, {} failed",
                report.advanced, report.ended, report.skipped, report.failed
            ),
        })
    }
}

/// Runs `OnCallDutyPolicyExecutionLog:PageAgainAfterAcknowledgementTimeout`
/// ([`page_again_after_ack_timeout`]) until the run's deadline.
#[derive(Debug)]
struct PageAgainAfterAcknowledgementTimeout {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for PageAgainAfterAcknowledgementTimeout {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let (oncall_store, dispatcher, run_message_config) =
            build_worker_paging_runtime(&self.deps);
        let deps = PageAgainDeps {
            pool: &self.deps.pool,
            cache: self.deps.cache.as_ref(),
            oncall_store,
            dispatcher,
            run_message_config: &run_message_config,
        };
        let deadline = ctx.deadline.clone();
        let has_passed = move || deadline.has_passed();
        let report = page_again_after_ack_timeout(deps, Utc::now(), &has_passed)
            .await
            .map_err(failed)?;
        Ok(JobExecutionResult {
            records_processed: report.processed(),
            summary: format!(
                "{PAGE_AGAIN_AFTER_ACK_TIMEOUT}: {} paged again, {} stopped, {} skipped, {} recovered, {} failed",
                report.paged_again, report.stopped, report.skipped, report.recovered_claims, report.failed
            ),
        })
    }
}

/// Runs `UserOnCallLog:ExecutePendingExecutions` (`#14107`).
#[derive(Debug)]
struct UserOnCallExecutePending {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for UserOnCallExecutePending {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let dispatcher = build_live_dispatcher(&self.deps);
        let deps = UserOnCallPendingDeps {
            pool: &self.deps.pool,
            service: &self.deps.service,
            cache: self.deps.cache.as_ref(),
            dispatcher: &dispatcher,
        };
        let deadline = ctx.deadline.clone();
        let has_passed = move || deadline.has_passed();
        let report = execute_pending_user_on_call_logs(deps, Utc::now(), &has_passed)
            .await
            .map_err(failed)?;
        Ok(JobExecutionResult {
            records_processed: report.processed(),
            summary: format!(
                "{USER_ON_CALL_EXECUTE_PENDING}: {} dispatched, {} completed, {} merged, {} recovered, {} skipped, {} failed; {} notifications sent again, {} given up",
                report.rules_dispatched,
                report.completed,
                report.merged_settled,
                report.claims_recovered,
                report.skipped,
                report.failed,
                report.notifications_sent_again,
                report.notifications_given_up
            ),
        })
    }
}

/// Runs `UserOnCallLogTimeline:SettleStuckNotifications`.
#[derive(Debug)]
struct UserOnCallSettleStuckTimelines {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for UserOnCallSettleStuckTimelines {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        if ctx.deadline.has_passed() {
            return Ok(JobExecutionResult {
                records_processed: 0,
                summary: format!("{USER_ON_CALL_SETTLE_STUCK_TIMELINES}: deadline passed"),
            });
        }
        let run = run_stuck_notification_check(&self.deps.service, &self.deps.pool, Utc::now())
            .await
            .map_err(failed)?;
        let within = run.within_the_look_back;
        let before = run.before_the_look_back;
        Ok(JobExecutionResult {
            records_processed: run.settled(),
            summary: format!(
                "{USER_ON_CALL_SETTLE_STUCK_TIMELINES}: {} settled of {} still Sending in the last day ({} moved on, {} failed); {} settled of {} older",
                within.settled, within.found, within.moved_on, within.failed, before.settled, before.found
            ),
        })
    }
}

/// Runs `OnCallDutyPolicyExecutionLog:ReviewAiFirstResponderHolds` (`#14052`).
#[derive(Debug)]
struct ReviewAiFirstResponderHolds {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for ReviewAiFirstResponderHolds {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let (oncall_store, dispatcher, run_message_config) =
            build_worker_paging_runtime(&self.deps);
        let deps = ReviewAiHoldsDeps {
            pool: &self.deps.pool,
            service: &self.deps.service,
            cache: self.deps.cache.as_ref(),
            oncall_store,
            dispatcher,
            run_message_config: &run_message_config,
        };
        let deadline = ctx.deadline.clone();
        let has_passed = move || deadline.has_passed();
        let report = review_ai_first_responder_holds(deps, Utc::now(), &has_passed)
            .await
            .map_err(failed)?;
        Ok(JobExecutionResult {
            records_processed: report.acted(),
            summary: format!(
                "{REVIEW_AI_FIRST_RESPONDER_HOLDS}: {} reviewed, {} kept, {} resolved, {} handed off, {} skipped, {} failed",
                report.reviewed,
                report.kept,
                report.resolved,
                report.handed_off,
                report.skipped,
                report.failed
            ),
        })
    }
}

/// Runs `OnCallDutySchedule:RefreshHolidayCalendars` (`#14089`): claims due
/// `HolidayCalendar` rows with external ICS URLs, fetches and parses them via
/// [`LiveNotificationDispatcher::refresh_holiday_calendar`] (SSRF pinned DNS +
/// 2 MiB cap), short-circuits unchanged SHA-256 `contentDigest`s, transactionally replaces
/// `Holiday` rows (`isFromCalendarLink = TRUE`), and tells the schedules whose layers are off
/// on the calendar, as Node's `HolidayCalendarRefresher.readCalendar` does.
#[derive(Debug)]
struct RefreshHolidayCalendars {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for RefreshHolidayCalendars {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        if ctx.deadline.has_passed() {
            return Ok(JobExecutionResult {
                records_processed: 0,
                summary: format!("{REFRESH_HOLIDAY_CALENDARS}: deadline passed"),
            });
        }
        let now = Utc::now();
        let lease_until = now + ChronoDuration::minutes(HOLIDAY_CALENDAR_LEASE_MINUTES);
        let dispatcher = build_live_dispatcher(&self.deps);
        let secret = self.deps.env.encryption_secret_or_default();
        let previous = self.deps.env.previous_encryption_secret();

        let claimed = sqlx::query(
            r#"WITH due AS (
                   SELECT "_id"
                   FROM "HolidayCalendar"
                   WHERE "deletedAt" IS NULL
                     AND "calendarUrl" IS NOT NULL
                     AND BTRIM("calendarUrl") <> ''
                     AND ("nextReadAt" IS NULL OR "nextReadAt" <= $1)
                   ORDER BY "_id" ASC
                   LIMIT $2
                   FOR UPDATE SKIP LOCKED
               )
               UPDATE "HolidayCalendar" AS cal
               SET "lastReadAttemptAt" = $1,
                   "nextReadAt" = $3,
                   "updatedAt" = $1,
                   "version" = cal."version" + 1
               FROM due
               WHERE cal."_id" = due."_id"
               RETURNING cal."_id", cal."projectId", cal."name",
                         cal."calendarUrl", cal."calendarHost", cal."contentDigest""#,
        )
        .bind(now)
        .bind(HOLIDAY_CALENDAR_BATCH)
        .bind(lease_until)
        .fetch_all(&self.deps.pool)
        .await
        .map_err(failed)?;

        let mut processed = 0u64;
        for row in claimed {
            if ctx.deadline.has_passed() {
                break;
            }
            let cal_id: Uuid = row.try_get("_id").map_err(failed)?;
            let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
            let name: String = row.try_get("name").unwrap_or_default();
            let raw_url: String = row.try_get("calendarUrl").unwrap_or_default();
            let calendar_host: Option<String> = row.try_get("calendarHost").ok().flatten();
            let prev_digest: Option<String> = row.try_get("contentDigest").ok().flatten();

            let decrypted_url = if raw_url
                .trim()
                .starts_with(ou_crypto::ENCRYPTED_VALUE_PREFIX)
            {
                decrypt_with_rotation(raw_url.trim(), &secret, previous.as_deref())
                    .unwrap_or_default()
            } else {
                raw_url.trim().to_string()
            };

            let record = HolidayCalendarRecord {
                id: cal_id.to_string(),
                project_id: project_id.to_string(),
                name,
                calendar_url: (!decrypted_url.is_empty()).then_some(decrypted_url),
                calendar_host,
                holidays: Vec::new(),
                last_read_at: None,
                last_read_attempt_at: Some(now),
                last_read_error: None,
                last_read_http_status: None,
                next_read_at: Some(lease_until),
            };

            match dispatcher.refresh_holiday_calendar(&record).await {
                Ok((holidays, _status)) => {
                    // As Node's `HolidayCalendarRefresher.readCalendar` keeps a read.
                    let holidays: Vec<(String, String, String)> = holidays
                        .iter()
                        .map(|holiday| {
                            (
                                holiday.starts_on.clone(),
                                holiday.ends_on.clone(),
                                holiday_name(holiday.name.as_deref()),
                            )
                        })
                        .collect();
                    let digest = holidays_digest(&holidays);
                    let next_read = now + ChronoDuration::hours(HOLIDAY_CALENDAR_SUCCESS_HOURS);

                    if prev_digest.as_deref() == Some(digest.as_str()) {
                        // The same holidays as the last read: it worked, and nothing changes.
                        sqlx::query(
                            r#"UPDATE "HolidayCalendar"
                               SET "lastReadAt" = $2,
                                   "lastReadError" = NULL,
                                   "lastReadHttpStatus" = NULL,
                                   "nextReadAt" = $3,
                                   "updatedAt" = NOW(),
                                   "version" = "version" + 1
                               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                        )
                        .bind(cal_id)
                        .bind(now)
                        .bind(next_read)
                        .execute(&self.deps.pool)
                        .await
                        .map_err(failed)?;
                    } else {
                        let mut tx = self.deps.pool.begin().await.map_err(failed)?;
                        // The link may have been replaced or removed while it was read: what
                        // it gave is then not the calendar's any more.
                        let current: Option<Option<String>> = sqlx::query_scalar(
                            r#"SELECT "calendarUrl" FROM "HolidayCalendar"
                               WHERE "_id" = $1 AND "deletedAt" IS NULL
                               FOR UPDATE"#,
                        )
                        .bind(cal_id)
                        .fetch_optional(&mut *tx)
                        .await
                        .map_err(failed)?;
                        if current.flatten().as_deref() != Some(raw_url.as_str()) {
                            tx.rollback().await.map_err(failed)?;
                            continue;
                        }
                        sqlx::query(
                            r#"DELETE FROM "Holiday"
                               WHERE "holidayCalendarId" = $1
                                 AND "isFromCalendarLink" = TRUE"#,
                        )
                        .bind(cal_id)
                        .execute(&mut *tx)
                        .await
                        .map_err(failed)?;

                        for (starts_on, ends_on, h_name) in &holidays {
                            sqlx::query(
                                r#"INSERT INTO "Holiday"
                                   ("_id", "version", "projectId", "holidayCalendarId",
                                    "name", "startsOn", "endsOn", "isFromCalendarLink",
                                    "createdByActorType", "createdAt", "updatedAt")
                                   VALUES ($1, 1, $2, $3, $4, $5, $6, TRUE, 'System', $7, $7)"#,
                            )
                            .bind(Uuid::new_v4())
                            .bind(project_id)
                            .bind(cal_id)
                            .bind(h_name)
                            .bind(starts_on)
                            .bind(ends_on)
                            .bind(now)
                            .execute(&mut *tx)
                            .await
                            .map_err(failed)?;
                        }

                        sqlx::query(
                            r#"UPDATE "HolidayCalendar"
                               SET "lastReadAt" = $2,
                                   "lastReadError" = NULL,
                                   "lastReadHttpStatus" = NULL,
                                   "contentDigest" = $3,
                                   "nextReadAt" = $4,
                                   "updatedAt" = NOW(),
                                   "version" = "version" + 1
                               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                        )
                        .bind(cal_id)
                        .bind(now)
                        .bind(&digest)
                        .bind(next_read)
                        .execute(&mut *tx)
                        .await
                        .map_err(failed)?;
                        tx.commit().await.map_err(failed)?;
                        // The schedules off on the calendar's holidays are told, as Node's
                        // `HolidayService.tellCalendarsChanged` tells them.
                        if let Err(err) = crate::pg::mark_schedules_off_on_holiday_calendars(
                            &self.deps.pool,
                            &[cal_id],
                        )
                        .await
                        {
                            tracing::error!(
                                calendar_id = %cal_id,
                                error = %err,
                                "Failed marking schedule rosterRefreshDueAt after holiday sync"
                            );
                            leave_due(
                                &self.deps.pool,
                                None,
                                OFF_ON_CALENDARS,
                                &[cal_id],
                                Utc::now(),
                            )
                            .await;
                        }
                    }
                }
                Err(err) => {
                    let (code, http_status) = parse_calendar_read_error(&err);
                    let next_read = now + ChronoDuration::minutes(HOLIDAY_CALENDAR_RETRY_MINUTES);
                    if let Err(db_err) = sqlx::query(
                        r#"UPDATE "HolidayCalendar"
                           SET "lastReadError" = $2,
                               "lastReadHttpStatus" = $3,
                               "nextReadAt" = $4,
                               "updatedAt" = NOW(),
                               "version" = "version" + 1
                           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(cal_id)
                    .bind(code.as_str())
                    .bind(http_status.map(i32::from))
                    .bind(next_read)
                    .execute(&self.deps.pool)
                    .await
                    {
                        tracing::error!(
                            calendar_id = %cal_id,
                            error = %db_err,
                            "Failed recording HolidayCalendar read error"
                        );
                    }
                }
            }
            processed = processed.saturating_add(1);
        }

        Ok(JobExecutionResult {
            records_processed: processed,
            summary: format!(
                "{REFRESH_HOLIDAY_CALENDARS}: refreshed {processed} holiday calendar(s)"
            ),
        })
    }
}

#[derive(Debug)]
struct RefreshHandoffTime {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for RefreshHandoffTime {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let (oncall_store, _, _) = build_worker_paging_runtime(&self.deps);
        let notifications = UserNotificationService::from_executor_deps(&self.deps);
        let public_base_url = self.deps.public_base_url();
        let locks = Semaphore::from_backend(self.deps.valkey.as_deref());
        let deadline = ctx.deadline.clone();
        let has_passed = move || deadline.has_passed();
        let handoff = HandoffDeps {
            pool: &self.deps.pool,
            oncall_store: oncall_store.as_ref(),
            notifications: &notifications,
            public_base_url: &public_base_url,
            locks: &locks,
            channels: &PolicyChannels::from_executor_deps(&self.deps),
            user_groups: self.deps.workspace_user_groups.as_ref(),
        };
        let count = run_refresh_handoff_time(&handoff, Utc::now(), &has_passed)
            .await
            .map_err(failed)?;
        Ok(JobExecutionResult {
            records_processed: count,
            summary: format!("{REFRESH_HANDOFF_TIME}: looked at {count} schedule(s)"),
        })
    }
}

#[derive(Debug)]
struct SendShiftReminders {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for SendShiftReminders {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let (oncall_store, _, _) = build_worker_paging_runtime(&self.deps);
        let notifications = UserNotificationService::from_executor_deps(&self.deps);
        let public_base_url = self.deps.public_base_url();
        let deadline = ctx.deadline.clone();
        let has_passed = move || deadline.has_passed();
        let reminders = ShiftReminderDeps {
            pool: &self.deps.pool,
            oncall_store: oncall_store.as_ref(),
            notifications: &notifications,
            public_base_url: &public_base_url,
            cache: self
                .deps
                .valkey
                .as_deref()
                .map(|valkey| valkey as &dyn ou_cache::CacheBackend),
        };
        let stats = run_shift_reminder_sweep(&reminders, Utc::now(), &has_passed)
            .await
            .map_err(failed)?;
        Ok(JobExecutionResult {
            records_processed: stats.sent,
            summary: format!(
                "{SEND_SHIFT_REMINDERS}: sent {} shift reminder(s), {} skipped as late, {} send failure(s), {} error(s)",
                stats.sent, stats.skipped_late, stats.send_failures, stats.errors
            ),
        })
    }
}

#[derive(Debug)]
struct TellLayerChanges {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for TellLayerChanges {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let (oncall_store, _, _) = build_worker_paging_runtime(&self.deps);
        let notifications = UserNotificationService::from_executor_deps(&self.deps);
        let public_base_url = self.deps.public_base_url();
        let locks = Semaphore::from_backend(self.deps.valkey.as_deref());
        let deadline = ctx.deadline.clone();
        let has_passed = move || deadline.has_passed();
        let handoff = HandoffDeps {
            pool: &self.deps.pool,
            oncall_store: oncall_store.as_ref(),
            notifications: &notifications,
            public_base_url: &public_base_url,
            locks: &locks,
            channels: &PolicyChannels::from_executor_deps(&self.deps),
            user_groups: self.deps.workspace_user_groups.as_ref(),
        };
        let count = run_tell_layer_changes(&handoff, Utc::now(), &has_passed)
            .await
            .map_err(failed)?;
        Ok(JobExecutionResult {
            records_processed: count,
            summary: format!("{TELL_LAYER_CHANGES}: refreshed {count} schedule(s)"),
        })
    }
}

#[derive(Debug)]
struct BackfillNotificationRulesForNewSeverities {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for BackfillNotificationRulesForNewSeverities {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let deadline = ctx.deadline.clone();
        let has_passed = move || deadline.has_passed();
        let locks = Semaphore::from_backend(self.deps.valkey.as_deref());
        let count = run_backfill_notification_rules_for_new_severities(
            &self.deps.pool,
            &locks,
            &has_passed,
        )
        .await
        .map_err(failed)?;
        Ok(JobExecutionResult {
            records_processed: count,
            summary: format!(
                "{BACKFILL_NOTIFICATION_RULES_FOR_NEW_SEVERITIES}: backfilled {count} rule(s)"
            ),
        })
    }
}

#[derive(Debug)]
struct WeeklyReadinessDigest {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for WeeklyReadinessDigest {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let secret = self.deps.env.encryption_secret().unwrap_or_default();
        let previous = self.deps.env.previous_encryption_secret();
        let deps = DigestDeps {
            pool: self.deps.pool.clone(),
            // Who cannot be paged counts a custom channel only while custom channels are active.
            store: Arc::new(
                PgOnCallStore::new(self.deps.pool.clone(), secret, previous)
                    .with_enterprise_features(Arc::clone(&self.deps.enterprise_features)),
            ),
            cache: Arc::clone(&self.deps.cache),
            mail: self.deps.effective_mail_service(),
            dashboard_url: DashboardUrl::from_env(&self.deps.env),
        };
        let count = run_weekly_readiness_digest(&deps, &ctx.deadline, Utc::now())
            .await
            .map_err(failed)?;
        Ok(JobExecutionResult {
            records_processed: count,
            summary: format!("{WEEKLY_READINESS_DIGEST}: sent {count} digest email(s)"),
        })
    }
}

/// Gives a member of a project what one starts with, where that could not be written as they
/// joined: a page reaches them once this is done.
#[derive(Debug)]
struct SetUpWhoJoined {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for SetUpWhoJoined {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let data = ctx.payload.get("data").unwrap_or(&serde_json::Value::Null);
        let member = NewMember::deserialize(data).map_err(failed)?;
        member.set_up(&self.deps.pool).await.map_err(failed)?;
        Ok(JobExecutionResult {
            records_processed: 1,
            summary: format!("{}: set up a member of a project", spec.name),
        })
    }
}

/// Gives a notification method that was verified its default rules, where that could not be done
/// right then: a page reaches it once this is done.
#[derive(Debug)]
struct GiveDefaultRules {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for GiveDefaultRules {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let data = ctx.payload.get("data").unwrap_or(&serde_json::Value::Null);
        let way = WayToBePaged::deserialize(data).map_err(failed)?;
        let given = way.give_rules_later(&self.deps.pool, Some(&*self.deps.service));
        given.await.map_err(failed)?;
        Ok(JobExecutionResult {
            records_processed: 1,
            summary: format!("{}: gave a notification method its rules", spec.name),
        })
    }
}

/// Tells people which on-call policies page them from now on, or no longer do.
#[derive(Debug)]
struct TellWhomPoliciesPage {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for TellWhomPoliciesPage {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let deps = &self.deps;
        let data = ctx.payload.get("data").unwrap_or(&serde_json::Value::Null);
        let now = Utc::now();
        let news = match spec.name {
            MEMBER_JOINED_JOB => {
                let joined = MemberJoined::deserialize(data).map_err(failed)?;
                read_news_of_joining(&deps.pool, &joined, now).await
            }
            MEMBERS_LEFT_JOB => {
                let left = MembersLeft::deserialize(data).map_err(failed)?;
                let store = PgOnCallStore::new(
                    deps.pool.clone(),
                    deps.env.encryption_secret_or_default(),
                    deps.env.previous_encryption_secret(),
                );
                read_news_of_leaving(&deps.pool, &store, &left, now).await
            }
            name => {
                let told = policy_notices::tell(deps, data).await?;
                return Ok(JobExecutionResult {
                    records_processed: told,
                    summary: format!("{name}: told {told} people"),
                });
            }
        };
        let queue = PgJobQueue::new(deps.pool.clone());
        let news = news.map_err(failed)?;
        let queued = queue.enqueue_many(&news.notices).await.map_err(failed)?;
        // After all that can fail: a job that runs again posts nothing twice.
        let channels = PolicyChannels::from_executor_deps(deps);
        for shift in &news.shifts {
            handoff_posts::post(&channels, &deps.pool, shift, now).await;
        }
        Ok(JobExecutionResult {
            records_processed: queued,
            summary: format!("{}: {queued} notices", spec.name),
        })
    }
}
