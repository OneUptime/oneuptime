//! The on-call policy run jobs as the worker runs them: each an executor of `ou-workers`'
//! catalog job of Node's name, reading and writing through the worker's stores
//! ([`ExecutorDeps`]). The server puts them on its executors with [`register_executors`].

use crate::escalation::EscalationEngine;
use crate::holiday_calendar_reads::read_due;
use crate::hooks::invalidate_on_duty_policies_projects;
use crate::live_notifications::LiveNotificationDispatcher;
use crate::paging_feed::PagingFeed;
use crate::pg::PgOnCallStore;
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
use crate::policy_runs::policy_notices;
use crate::policy_runs::run_message::RunMessageConfig;
use crate::policy_runs::schedule_handoff::HandoffDeps;
use crate::policy_runs::schedule_roster::{
    run_refresh_handoff_time, run_tell_layer_changes, tell_overrides, OverriddenPeople,
    BACKFILL_NOTIFICATION_RULES_FOR_NEW_SEVERITIES, REFRESH_HANDOFF_TIME, SEND_SHIFT_REMINDERS,
    TELL_LAYER_CHANGES,
};
use crate::policy_runs::severity_rule_backfill::run_backfill_notification_rules_for_new_severities;
use crate::policy_runs::shift_reminders::{run_shift_reminder_sweep, ShiftReminderDeps};
use crate::policy_runs::stuck::{settle_stuck_runs, StuckRunsDeps, TIMEOUT_STUCK_EXECUTIONS};
#[cfg(any(test, feature = "testing"))]
use crate::policy_runs::undelivered_level::UndeliveredLevels;
use crate::policy_runs::user_on_call_pending::{
    execute_pending_user_on_call_logs, run_stuck_notification_check, UserOnCallPendingDeps,
    USER_ON_CALL_EXECUTE_PENDING, USER_ON_CALL_SETTLE_STUCK_TIMELINES,
};
use crate::readiness::digest::{self, run_weekly_readiness_digest, WEEKLY_READINESS_DIGEST};
use crate::state::{NotificationDispatcher, OnCallStore, SystemClock};
use async_trait::async_trait;
use chrono::Utc;
use ou_auth::joined_and_left::{MemberJoined, MembersLeft, MEMBERS_LEFT_JOB, MEMBER_JOINED_JOB};
use ou_auth::member_set_up::{NewMember, SET_UP_JOB};
use ou_auth::way_to_be_paged::{WayToBePaged, GIVE_RULES_JOB};
use ou_cache::redis_semaphore::Semaphore;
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
use std::sync::Arc;
use uuid::Uuid;

const EXPO_PUSH_SEND_URL: &str = "https://exp.host/--/api/v2/push/send";
const EXPO_PUSH_RECEIPTS_URL: &str = "https://exp.host/--/api/v2/push/getReceipts";

/// Job name for refreshing on-call holiday calendars from linked ICS URLs (`#14089`).
pub const REFRESH_HOLIDAY_CALENDARS: &str = "OnCallDutySchedule:RefreshHolidayCalendars";

/// The jobs of on-call policies that Node's catalog does not have. The first two tell people
/// which policies page them; the others see to it that a page can reach somebody at all.
static JOBS_NODE_DID_NOT_HAVE: [JobSpec; 4] = [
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
    policy_notices::register(registry, deps);
    digest::register(registry, deps);
}

fn build_live_dispatcher(deps: &ExecutorDeps) -> LiveNotificationDispatcher {
    let mut dispatcher = LiveNotificationDispatcher::for_server(
        deps.pool.clone(),
        Some(deps.effective_mail_service()),
        deps.env.encryption_secret_or_default(),
        deps.env.previous_encryption_secret(),
        Arc::clone(&deps.milestones),
    )
    .with_billing_enabled(deps.billing_enabled)
    .with_public_base_url(deps.public_base_url())
    .with_env((*deps.env).clone())
    .with_cache(Arc::clone(&deps.cache))
    .with_paging_feed(paging_feed_of(deps))
    .with_enterprise_features(Arc::clone(&deps.enterprise_features))
    .with_workspace_messaging(Arc::clone(&deps.workspace_messaging));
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

fn build_oncall_store(deps: &ExecutorDeps) -> PgOnCallStore {
    let secret = deps.env.encryption_secret_or_default();
    let previous = deps.env.previous_encryption_secret();
    PgOnCallStore::for_server(
        deps.pool.clone(),
        secret,
        previous,
        Arc::clone(&deps.milestones),
    )
    .with_paging_feed(paging_feed_of(deps))
    .with_enterprise_features(Arc::clone(&deps.enterprise_features))
}

fn build_worker_paging_runtime(
    deps: &ExecutorDeps,
) -> (
    Arc<dyn OnCallStore>,
    Arc<dyn NotificationDispatcher>,
    RunMessageConfig,
) {
    let dispatcher = build_live_dispatcher(deps);
    let oncall_store: Arc<dyn OnCallStore> = Arc::new(build_oncall_store(deps));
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
#[cfg(any(test, feature = "testing"))]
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
                "{USER_ON_CALL_EXECUTE_PENDING}: {} dispatched, {} completed, {} merged, {} recovered, {} skipped, {} failed; {} notifications sent again, {} given up; {} summaries",
                report.rules_dispatched,
                report.completed,
                report.merged_settled,
                report.claims_recovered,
                report.skipped,
                report.failed,
                report.notifications_sent_again,
                report.notifications_given_up,
                report.summaries_begun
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

/// Runs `OnCallDutySchedule:RefreshHolidayCalendars` (`#14089`): reads the links of the holiday
/// calendars that are due ([`read_due`]).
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
        let store = PgOnCallStore::for_server(
            self.deps.pool.clone(),
            self.deps.env.encryption_secret_or_default(),
            self.deps.env.previous_encryption_secret(),
            Arc::clone(&self.deps.milestones),
        );
        let links = build_live_dispatcher(&self.deps);
        let read = read_due(&store, &links, &ctx.deadline)
            .await
            .map_err(failed)?;
        Ok(JobExecutionResult {
            records_processed: read,
            summary: format!("{REFRESH_HOLIDAY_CALENDARS}: read {read} holiday calendar(s)"),
        })
    }
}

/// What a hand-off reads and writes through, as the worker has it ([`HandoffDeps`]).
struct HandoffParts<'a> {
    of: &'a ExecutorDeps,
    oncall_store: PgOnCallStore,
    notifications: UserNotificationService,
    public_base_url: String,
    locks: Semaphore,
    channels: PolicyChannels,
}

impl<'a> HandoffParts<'a> {
    fn of(deps: &'a ExecutorDeps) -> Self {
        Self {
            of: deps,
            oncall_store: build_oncall_store(deps),
            notifications: UserNotificationService::from_executor_deps(deps),
            public_base_url: deps.public_base_url(),
            locks: Semaphore::from_backend(deps.valkey.as_deref()),
            channels: PolicyChannels::from_executor_deps(deps),
        }
    }

    fn deps(&self) -> HandoffDeps<'_> {
        HandoffDeps {
            pool: &self.of.pool,
            oncall_store: &self.oncall_store,
            notifications: &self.notifications,
            public_base_url: &self.public_base_url,
            locks: &self.locks,
            channels: &self.channels,
            user_groups: self.of.workspace_user_groups.as_ref(),
        }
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
        let parts = HandoffParts::of(&self.deps);
        let deadline = ctx.deadline.clone();
        let has_passed = move || deadline.has_passed();
        let count = run_refresh_handoff_time(&parts.deps(), Utc::now(), &has_passed)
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
        let parts = HandoffParts::of(&self.deps);
        let deadline = ctx.deadline.clone();
        let has_passed = move || deadline.has_passed();
        let count = run_tell_layer_changes(&parts.deps(), Utc::now(), &has_passed)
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
        let count = run_weekly_readiness_digest(&self.deps, &ctx.deadline, Utc::now())
            .await
            .map_err(failed)?;
        Ok(JobExecutionResult {
            records_processed: count,
            summary: format!(
                "{WEEKLY_READINESS_DIGEST}: the owners of {count} project(s) are to be emailed"
            ),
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

/// Works out which on-call policies page those who joined from now on, or no longer page those who
/// left, and owes them what they are to be told.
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
        let joined = (spec.name == MEMBER_JOINED_JOB)
            .then(|| MemberJoined::deserialize(data))
            .transpose()
            .map_err(failed)?;
        let news = if let Some(joined) = &joined {
            read_news_of_joining(&deps.pool, joined, now).await
        } else {
            let left = MembersLeft::deserialize(data).map_err(failed)?;
            let store = PgOnCallStore::for_server(
                deps.pool.clone(),
                deps.env.encryption_secret_or_default(),
                deps.env.previous_encryption_secret(),
                Arc::clone(&deps.milestones),
            );
            read_news_of_leaving(&deps.pool, &store, &left, now).await
        };
        let news = news.map_err(failed)?;
        let owed = news.notices.len();
        let name = format!("policies-and-members:{}", Uuid::new_v4());
        let notices = policy_notices::owe(&deps.pool, &name, news.notices).await;
        notices.map_err(failed)?;
        // After all that can fail: a job that runs again posts nothing twice.
        let channels = PolicyChannels::from_executor_deps(deps);
        for shift in &news.shifts {
            handoff_posts::post(&channels, &deps.pool, shift, now).await;
        }
        if let Some(joined) = joined.filter(|_| !news.covers_for.is_empty()) {
            let people = OverriddenPeople {
                overridden: news.covers_for,
                covers: vec![joined.user_id],
            };
            let parts = HandoffParts::of(deps);
            tell_overrides(&parts.deps(), joined.project_id, &people, now).await;
            let project = joined.project_id.to_string();
            invalidate_on_duty_policies_projects(Some(&deps.cache), [project]).await;
        }
        Ok(JobExecutionResult {
            records_processed: u64::try_from(owed).unwrap_or(u64::MAX),
            summary: format!("{}: {owed} notices", spec.name),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::milestones::{
        ActivationMilestone, MilestoneAnalyticsEvent, MilestoneAnalyticsSink, ProjectMilestones,
    };
    use ou_db_pg::{AccessChangeRelay, PgService, PgServiceConfig, SqlxPgExecutor};
    use std::sync::Mutex;

    #[derive(Debug, Default)]
    struct RecordingMilestoneSink {
        events: Mutex<Vec<MilestoneAnalyticsEvent>>,
    }

    #[async_trait]
    impl MilestoneAnalyticsSink for RecordingMilestoneSink {
        async fn capture(&self, event: MilestoneAnalyticsEvent) {
            if let Ok(mut guard) = self.events.lock() {
                guard.push(event);
            }
        }
    }

    #[tokio::test]
    async fn worker_paging_runtime_wires_shared_milestones_and_captures_first_page_analytics(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let sink = Arc::new(RecordingMilestoneSink::default());
        let milestones = Arc::new(ProjectMilestones::new(
            pool.clone(),
            AccessChangeRelay::new(),
            Some(Arc::clone(&sink) as Arc<dyn MilestoneAnalyticsSink>),
        ));
        let service = Arc::new(
            PgService::new(
                Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
                PgServiceConfig::without_key(),
            )
            .with_milestones(Arc::clone(&milestones)),
        );
        let deps = ExecutorDeps::for_server(
            pool.clone(),
            service,
            Arc::new(LocalCacheBackend::new(32)),
            Arc::clone(&milestones),
            Arc::new(ou_db_pg::workspace_messaging::NoopWorkspaceMessaging),
        );

        let dispatcher = build_live_dispatcher(&deps);
        assert!(Arc::ptr_eq(&dispatcher.milestones(), &milestones));
        let oncall_store = build_oncall_store(&deps);
        assert!(Arc::ptr_eq(&oncall_store.milestones(), &milestones));

        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdOwnerEmail", "version")
               VALUES ($1, 'Worker Milestone', $2, 'founder@acme.test', 1)"#,
        )
        .bind(project_id)
        .bind(format!("wm-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        assert!(
            oncall_store
                .milestones()
                .reach(
                    &project_id.to_string(),
                    ActivationMilestone::FirstOnCallPolicyExecuted,
                    None,
                )
                .await
        );
        assert!(
            dispatcher
                .milestones()
                .reach(
                    &project_id.to_string(),
                    ActivationMilestone::FirstNotificationDelivered,
                    None,
                )
                .await
        );

        let captured: Vec<String> = sink
            .events
            .lock()
            .map(|guard| guard.iter().map(|e| e.event_name.clone()).collect())
            .unwrap_or_default();
        assert!(
            captured
                .iter()
                .any(|name| name == &ActivationMilestone::FirstOnCallPolicyExecuted.event_name()),
            "worker store milestones must capture first-policy-executed event, got {captured:?}"
        );
        assert!(
            captured
                .iter()
                .any(|name| name == &ActivationMilestone::FirstNotificationDelivered.event_name()),
            "worker dispatcher milestones must capture first-notification-delivered event, got {captured:?}"
        );
        Ok(())
    }
}
