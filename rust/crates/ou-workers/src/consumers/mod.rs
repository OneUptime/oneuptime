//! Production queue consumers for the 5 non-catalog background queues:
//! - [`QueueName::MarketingEvent`] (`marketing_event`)
//! - [`QueueName::AuditLogWrite`] (`audit_log_write`)
//! - [`QueueName::RecordCreatedFollowUp`] (`record_created_follow_up`)
//! - [`QueueName::AIInvestigation`] (`ai_investigation`)
//! - [`QueueName::Telemetry`] (`telemetry`)

pub mod accepted_batches;
pub mod ai_investigation;
pub mod audit_log_write;
pub mod marketing_event;
pub mod probe_ingest_queues;
pub mod probe_offline;
pub mod record_created_follow_up;
pub mod telemetry;
pub mod workflows_of_change;

use crate::consumers::ai_investigation::{
    AiInvestigationConsumer, AI_INVESTIGATION_HANDLER_NAME, RUN_AI_INVESTIGATION_JOB_NAME,
};
use crate::consumers::audit_log_write::{AuditLogWriteConsumer, AUDIT_LOG_WRITE_JOB_NAME};
use crate::consumers::marketing_event::{MarketingEventConsumer, MARKETING_EVENT_HANDLER_NAME};
use crate::consumers::probe_ingest_queues::register_probe_ingest_queue_consumers;
use crate::consumers::probe_offline::{ProbeOfflineReportConsumer, PROBE_OFFLINE_REPORT_QUEUE};
use crate::consumers::record_created_follow_up::{
    FollowUpHandlerKind, RecordCreatedFollowUpConsumer, DECLARED_ALERTS_FOLLOW_UP_JOB,
    EPISODE_MEMBERS_ADDED_POST_JOB, RECORD_CHANGED_PAGING_JOB, RECORD_CREATED_FOLLOW_UP_JOB,
    RECORD_LINE_OWED_JOB, RECORD_STATE_CHANGE_FOLLOW_UP_JOB, RECORD_STATE_CHANGE_STEPS_JOB,
    RECORD_VIDEO_CALLS_JOB,
};
use crate::consumers::telemetry::{
    TelemetryConsumer, PROCESS_TELEMETRY_JOB_NAME, TELEMETRY_HANDLER_NAME,
};
use crate::consumers::workflows_of_change::WorkflowsOfChangeConsumer;
use crate::cron::WorkerJobHandler;
use crate::executors::support::ExecutorDeps;
use crate::queues::{QueueName, DEFAULT_JOB_TIMEOUT_MS};
use crate::WorkerRuntime;
use ou_db_pg::workspace_messaging::OWED_POSTS_JOB;
use ou_db_pg::WORKFLOWS_OF_CHANGE_JOB;
use std::sync::Arc;

/// All 5 queues registered by [`register_queue_consumers`].
#[cfg(any(test, feature = "testkit"))]
pub const CONSUMER_QUEUES: [QueueName; 5] = [
    QueueName::MarketingEvent,
    QueueName::AuditLogWrite,
    QueueName::RecordCreatedFollowUp,
    QueueName::AIInvestigation,
    QueueName::Telemetry,
];

// How long a job of each queue may take. The queue's lock says nothing of that, as a worker renews
// it for as long as it works. A job ends by itself, since what it asks of a database or of another
// server has a time limit of its own: these only end one that never would. None is shorter than the
// work can take, as a job that is cut off is tried again, and does a part of its work twice.

/// One request, which is given 15 seconds.
const MARKETING_EVENT_TIMEOUT_MS: u64 = 60_000;
/// Looking which entries are stored, and storing the others: ClickHouse has 58 seconds for each.
const AUDIT_LOG_WRITE_TIMEOUT_MS: u64 = 3 * 60_000;
/// The pages, the channels and the messages of one record. A chat app has 30 seconds for each of
/// its answers, and a record can have many channels.
const RECORD_FOLLOW_UP_TIMEOUT_MS: u64 = 30 * 60_000;
/// The rows of one batch of telemetry that a Node.js server left, in a few inserts.
const TELEMETRY_TIMEOUT_MS: u64 = DEFAULT_JOB_TIMEOUT_MS;
/// One report of a probe, in a few statements.
const PROBE_REPORT_TIMEOUT_MS: u64 = DEFAULT_JOB_TIMEOUT_MS;

/// Registers production handlers for all 5 background queues on
/// `runtime.dictionary()` and calls `runtime.also_work(queue)` for each so
/// [`WorkerRuntime::run`] drives them whenever `WORKER_QUEUES` includes them.
pub fn register_queue_consumers(runtime: &WorkerRuntime, deps: &ExecutorDeps) {
    let dict = runtime.dictionary();

    // 1. MarketingEvent
    let marketing: Arc<dyn WorkerJobHandler> = Arc::new(MarketingEventConsumer::new(deps.clone()));
    dict.register_handler(
        MARKETING_EVENT_HANDLER_NAME,
        Some(MARKETING_EVENT_TIMEOUT_MS),
        marketing,
    );
    runtime.also_work(QueueName::MarketingEvent);

    // 2. AuditLogWrite
    let audit: Arc<dyn WorkerJobHandler> = Arc::new(AuditLogWriteConsumer::new(deps.clone()));
    dict.register_handler(
        AUDIT_LOG_WRITE_JOB_NAME,
        Some(AUDIT_LOG_WRITE_TIMEOUT_MS),
        audit,
    );
    runtime.also_work(QueueName::AuditLogWrite);

    // 3. RecordCreatedFollowUp (several job types on one queue)
    let follow_up_timeout = Some(RECORD_FOLLOW_UP_TIMEOUT_MS);
    // And, beside those, the workflows that wait for a change of a record.
    dict.register_handler(
        WORKFLOWS_OF_CHANGE_JOB,
        follow_up_timeout,
        Arc::new(WorkflowsOfChangeConsumer::new(deps.clone())),
    );
    dict.register_handler(
        RECORD_CREATED_FOLLOW_UP_JOB,
        follow_up_timeout,
        Arc::new(RecordCreatedFollowUpConsumer::new(
            deps.clone(),
            FollowUpHandlerKind::RecordCreated,
        )),
    );
    dict.register_handler(
        RECORD_STATE_CHANGE_FOLLOW_UP_JOB,
        follow_up_timeout,
        Arc::new(RecordCreatedFollowUpConsumer::new(
            deps.clone(),
            FollowUpHandlerKind::RecordStateChange,
        )),
    );
    dict.register_handler(
        RECORD_STATE_CHANGE_STEPS_JOB,
        follow_up_timeout,
        Arc::new(RecordCreatedFollowUpConsumer::new(
            deps.clone(),
            FollowUpHandlerKind::RecordStateChangeSteps,
        )),
    );
    dict.register_handler(
        EPISODE_MEMBERS_ADDED_POST_JOB,
        follow_up_timeout,
        Arc::new(RecordCreatedFollowUpConsumer::new(
            deps.clone(),
            FollowUpHandlerKind::EpisodeMembersAdded,
        )),
    );
    dict.register_handler(
        RECORD_CHANGED_PAGING_JOB,
        follow_up_timeout,
        Arc::new(RecordCreatedFollowUpConsumer::new(
            deps.clone(),
            FollowUpHandlerKind::RecordChanged,
        )),
    );
    dict.register_handler(
        DECLARED_ALERTS_FOLLOW_UP_JOB,
        follow_up_timeout,
        Arc::new(RecordCreatedFollowUpConsumer::new(
            deps.clone(),
            FollowUpHandlerKind::DeclaredAlerts,
        )),
    );
    dict.register_handler(
        OWED_POSTS_JOB,
        follow_up_timeout,
        Arc::new(RecordCreatedFollowUpConsumer::new(
            deps.clone(),
            FollowUpHandlerKind::OwedPosts,
        )),
    );
    dict.register_handler(
        RECORD_LINE_OWED_JOB,
        follow_up_timeout,
        Arc::new(RecordCreatedFollowUpConsumer::new(
            deps.clone(),
            FollowUpHandlerKind::OwedLine,
        )),
    );
    dict.register_handler(
        RECORD_VIDEO_CALLS_JOB,
        follow_up_timeout,
        Arc::new(RecordCreatedFollowUpConsumer::new(
            deps.clone(),
            FollowUpHandlerKind::RecordVideoCalls,
        )),
    );
    runtime.also_work(QueueName::RecordCreatedFollowUp);

    // 4. AIInvestigation (fail-closed placeholder unless overridden by `ou-app`/`ou-ai`, #16420)
    let ai_consumer: Arc<dyn WorkerJobHandler> = Arc::new(AiInvestigationConsumer::new(
        deps.clone(),
        runtime.shutdown_begun(),
    ));
    dict.register_handler(
        AI_INVESTIGATION_HANDLER_NAME,
        None,
        Arc::clone(&ai_consumer),
    );
    dict.register_handler(RUN_AI_INVESTIGATION_JOB_NAME, None, ai_consumer);
    runtime.also_work(QueueName::AIInvestigation);

    // 5. Telemetry
    let telemetry_timeout = Some(TELEMETRY_TIMEOUT_MS);
    let telemetry_consumer: Arc<dyn WorkerJobHandler> =
        Arc::new(TelemetryConsumer::new(deps.clone()));
    dict.register_handler(
        TELEMETRY_HANDLER_NAME,
        telemetry_timeout,
        Arc::clone(&telemetry_consumer),
    );
    dict.register_handler(
        PROCESS_TELEMETRY_JOB_NAME,
        telemetry_timeout,
        telemetry_consumer,
    );
    runtime.also_work(QueueName::Telemetry);

    // 6. Probe offline status reports (`probe-offline-report` raw queue + MonitorIngest handler, #14142)
    let probe_offline_consumer: Arc<dyn WorkerJobHandler> =
        Arc::new(ProbeOfflineReportConsumer::new(deps.clone()));
    dict.register_handler(
        PROBE_OFFLINE_REPORT_QUEUE,
        Some(PROBE_REPORT_TIMEOUT_MS),
        probe_offline_consumer,
    );
    runtime.also_work_raw_queue(
        PROBE_OFFLINE_REPORT_QUEUE,
        QueueName::MonitorIngest,
        PROBE_OFFLINE_REPORT_QUEUE,
    );

    // 8. The remaining probe diagnostics, discovery, packet-capture, agentless, and
    //    OpenStack-check raw queues (#14020)
    register_probe_ingest_queue_consumers(runtime, deps);
}
