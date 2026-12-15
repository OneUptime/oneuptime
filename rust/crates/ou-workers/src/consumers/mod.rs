//! Production queue consumers for the 6 non-catalog background queues:
//! - [`QueueName::MarketingEvent`] (`marketing_event`)
//! - [`QueueName::AuditLogWrite`] (`audit_log_write`)
//! - [`QueueName::RecordCreatedFollowUp`] (`record_created_follow_up`)
//! - [`QueueName::AIInvestigation`] (`ai_investigation`)
//! - [`QueueName::Telemetry`] (`telemetry`)
//! - [`QueueName::SessionReplay`] (`session_replay`)

pub mod ai_investigation;
pub mod audit_log_write;
pub mod marketing_event;
pub mod probe_ingest_queues;
pub mod probe_offline;
pub mod record_created_follow_up;
pub mod session_replay;
pub mod telemetry;

use crate::consumers::ai_investigation::{
    AiInvestigationConsumer, AI_INVESTIGATION_HANDLER_NAME, RUN_AI_INVESTIGATION_JOB_NAME,
};
use crate::consumers::audit_log_write::{AuditLogWriteConsumer, AUDIT_LOG_WRITE_JOB_NAME};
use crate::consumers::marketing_event::{MarketingEventConsumer, MARKETING_EVENT_HANDLER_NAME};
use crate::consumers::probe_ingest_queues::register_probe_ingest_queue_consumers;
use crate::consumers::probe_offline::{ProbeOfflineReportConsumer, PROBE_OFFLINE_REPORT_QUEUE};
use crate::consumers::record_created_follow_up::{
    FollowUpHandlerKind, RecordCreatedFollowUpConsumer, EPISODE_MEMBERS_ADDED_POST_JOB,
    RECORD_CREATED_FOLLOW_UP_JOB, RECORD_STATE_CHANGE_FOLLOW_UP_JOB,
};
use crate::consumers::session_replay::{SessionReplayConsumer, SESSION_REPLAY_HANDLER_NAME};
use crate::consumers::telemetry::{
    TelemetryConsumer, PROCESS_TELEMETRY_JOB_NAME, TELEMETRY_HANDLER_NAME,
};
use crate::cron::WorkerJobHandler;
use crate::executors::support::ExecutorDeps;
use crate::queues::QueueName;
use crate::WorkerRuntime;
use std::sync::Arc;

/// All 6 queues registered by [`register_queue_consumers`].
pub const CONSUMER_QUEUES: [QueueName; 6] = [
    QueueName::MarketingEvent,
    QueueName::AuditLogWrite,
    QueueName::RecordCreatedFollowUp,
    QueueName::AIInvestigation,
    QueueName::Telemetry,
    QueueName::SessionReplay,
];

fn lock_timeout_ms(queue: QueueName) -> Option<u64> {
    u64::try_from(queue.policy().lock_duration.as_millis()).ok()
}

/// Registers production handlers for all 6 background queues on
/// `runtime.dictionary()` and calls `runtime.also_work(queue)` for each so
/// [`WorkerRuntime::run`] drives them whenever `WORKER_QUEUES` includes them.
pub fn register_queue_consumers(runtime: &WorkerRuntime, deps: &ExecutorDeps) {
    let dict = runtime.dictionary();

    // 1. MarketingEvent
    let marketing: Arc<dyn WorkerJobHandler> = Arc::new(MarketingEventConsumer::new(deps.clone()));
    dict.register_handler(
        MARKETING_EVENT_HANDLER_NAME,
        lock_timeout_ms(QueueName::MarketingEvent),
        marketing,
    );
    runtime.also_work(QueueName::MarketingEvent);

    // 2. AuditLogWrite
    let audit: Arc<dyn WorkerJobHandler> = Arc::new(AuditLogWriteConsumer::new(deps.clone()));
    dict.register_handler(
        AUDIT_LOG_WRITE_JOB_NAME,
        lock_timeout_ms(QueueName::AuditLogWrite),
        audit,
    );
    runtime.also_work(QueueName::AuditLogWrite);

    // 3. RecordCreatedFollowUp (3 job types on one queue)
    let follow_up_timeout = lock_timeout_ms(QueueName::RecordCreatedFollowUp);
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
        EPISODE_MEMBERS_ADDED_POST_JOB,
        follow_up_timeout,
        Arc::new(RecordCreatedFollowUpConsumer::new(
            deps.clone(),
            FollowUpHandlerKind::EpisodeMembersAdded,
        )),
    );
    runtime.also_work(QueueName::RecordCreatedFollowUp);

    // 4. AIInvestigation (shares shutdown_begun watch for graceful hand-back)
    let ai_timeout = lock_timeout_ms(QueueName::AIInvestigation);
    let ai_consumer: Arc<dyn WorkerJobHandler> = Arc::new(AiInvestigationConsumer::new(
        deps.clone(),
        runtime.shutdown_begun(),
    ));
    dict.register_handler(
        AI_INVESTIGATION_HANDLER_NAME,
        ai_timeout,
        Arc::clone(&ai_consumer),
    );
    dict.register_handler(RUN_AI_INVESTIGATION_JOB_NAME, ai_timeout, ai_consumer);
    runtime.also_work(QueueName::AIInvestigation);

    // 5. Telemetry
    let telemetry_timeout = lock_timeout_ms(QueueName::Telemetry);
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

    // 6. SessionReplay
    let replay_timeout = lock_timeout_ms(QueueName::SessionReplay);
    let replay_consumer: Arc<dyn WorkerJobHandler> =
        Arc::new(SessionReplayConsumer::new(deps.clone()));
    dict.register_handler(SESSION_REPLAY_HANDLER_NAME, replay_timeout, replay_consumer);
    runtime.also_work(QueueName::SessionReplay);

    // 7. Probe offline status reports (`probe-offline-report` raw queue + MonitorIngest handler, #14142)
    let probe_offline_timeout = lock_timeout_ms(QueueName::MonitorIngest);
    let probe_offline_consumer: Arc<dyn WorkerJobHandler> =
        Arc::new(ProbeOfflineReportConsumer::new(deps.clone()));
    dict.register_handler(
        PROBE_OFFLINE_REPORT_QUEUE,
        probe_offline_timeout,
        probe_offline_consumer,
    );
    runtime.also_work_raw_queue(
        PROBE_OFFLINE_REPORT_QUEUE,
        QueueName::MonitorIngest,
        PROBE_OFFLINE_REPORT_QUEUE,
    );

    // 8. All 17 remaining probe diagnostics, discovery, packet-capture, agentless,
    //    OpenStack-check, data-security, and data-observability raw queues (#14020)
    register_probe_ingest_queue_consumers(runtime, deps);
}
