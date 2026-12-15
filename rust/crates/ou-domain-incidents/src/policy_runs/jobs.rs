//! The on-call policy run jobs as the worker runs them: each an executor of `ou-workers`'
//! catalog job of Node's name, reading and writing through the worker's stores
//! ([`ExecutorDeps`]). The server puts them on its executors with [`register_executors`].

use crate::live_notifications::LiveNotificationDispatcher;
use crate::pg::{PgOnCallStore, PgTwilioAccounts, ServerTwilioEnvironment};
use crate::policy_runs::ai_holds::{
    review_ai_first_responder_holds, ReviewAiHoldsDeps, REVIEW_AI_FIRST_RESPONDER_HOLDS,
};
use crate::policy_runs::execute_pending::{
    execute_pending_runs, ExecutePendingDeps, EXECUTE_PENDING_EXECUTIONS,
};
use crate::policy_runs::page_again::{
    page_again_after_ack_timeout, PageAgainDeps, PAGE_AGAIN_AFTER_ACK_TIMEOUT,
};
use crate::policy_runs::run_message::RunMessageConfig;
use crate::policy_runs::stuck::{settle_stuck_runs, StuckRunsDeps, TIMEOUT_STUCK_EXECUTIONS};
use crate::policy_runs::user_on_call_pending::{
    execute_pending_user_on_call_logs, settle_stuck_user_on_call_timelines, UserOnCallPendingDeps,
    USER_ON_CALL_EXECUTE_PENDING, USER_ON_CALL_SETTLE_STUCK_TIMELINES,
};
use crate::state::{NotificationDispatcher, OnCallStore};
use crate::twilio::TwilioAccountSource;
use async_trait::async_trait;
use chrono::Utc;
use ou_notifications::messaging_push::ExpoPushClient;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::failed;
use ou_workers::ExecutorDeps;
use std::sync::Arc;

const EXPO_PUSH_SEND_URL: &str = "https://exp.host/--/api/v2/push/send";
const EXPO_PUSH_RECEIPTS_URL: &str = "https://exp.host/--/api/v2/push/getReceipts";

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
}

fn build_live_dispatcher(deps: &ExecutorDeps) -> LiveNotificationDispatcher {
    let secret = deps
        .env
        .get_non_empty("ENCRYPTION_SECRET")
        .unwrap_or_default();
    let previous = deps.env.get_non_empty("ENCRYPTION_SECRET_PREVIOUS");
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
    .with_signing_key(
        deps.env
            .get_non_empty("TOKEN_SIGNING_KEY")
            .unwrap_or(secret),
    );
    if let Some(token) = deps.env.get_non_empty("EXPO_ACCESS_TOKEN") {
        dispatcher = dispatcher.with_expo_push_client(ExpoPushClient::new(
            EXPO_PUSH_SEND_URL,
            EXPO_PUSH_RECEIPTS_URL,
            Some(token),
        ));
    }
    dispatcher
}

fn build_worker_paging_runtime(
    deps: &ExecutorDeps,
) -> (
    Arc<dyn OnCallStore>,
    Arc<dyn NotificationDispatcher>,
    RunMessageConfig,
) {
    let secret = deps
        .env
        .get_non_empty("ENCRYPTION_SECRET")
        .unwrap_or_default();
    let previous = deps.env.get_non_empty("ENCRYPTION_SECRET_PREVIOUS");
    let dispatcher = build_live_dispatcher(deps);
    let oncall_store: Arc<dyn OnCallStore> = Arc::new(PgOnCallStore::new(
        deps.pool.clone(),
        secret.clone(),
        previous.clone(),
    ));
    let run_message_config = RunMessageConfig {
        encryption_secret: secret,
        previous_encryption_secret: previous,
        ..RunMessageConfig::default()
    };
    (oncall_store, Arc::new(dispatcher), run_message_config)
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
        let deps = StuckRunsDeps {
            pool: &self.deps.pool,
            service: &self.deps.service,
            cache: self.deps.cache.as_ref(),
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
                "{USER_ON_CALL_EXECUTE_PENDING}: {} dispatched, {} completed, {} merged, {} recovered, {} skipped, {} failed",
                report.rules_dispatched,
                report.completed,
                report.merged_settled,
                report.claims_recovered,
                report.skipped,
                report.failed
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
        let settled = settle_stuck_user_on_call_timelines(&self.deps.pool, Utc::now())
            .await
            .map_err(failed)?;
        Ok(JobExecutionResult {
            records_processed: settled,
            summary: format!("{USER_ON_CALL_SETTLE_STUCK_TIMELINES}: settled {settled} timelines"),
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
