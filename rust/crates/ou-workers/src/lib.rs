//! Background worker runtime, cron scheduler, distributed cron lease manager,
//! single-SQL owner-notification dispatcher, KEDA queue-backlog metrics router,
//! and the complete catalog of core and enterprise jobs (`ou-workers`).
//!
//! Built natively on PostgreSQL (`ou-jobs`) and `ou-cache` with zero BullMQ or
//! Redis queue code and zero `unsafe` blocks.

mod queue_backends;
mod runtime;

pub use queue_backends::*;
pub use runtime::*;

pub mod affected_resources;
pub mod after_a_change;
pub mod backlog;
pub mod begun_notices;
pub mod bullmq_cutover;
pub mod catalog;
pub mod consumers;
pub mod cron;
pub mod driver;
pub mod execution;
pub mod external_calendars;
pub mod instance_check_in;
pub mod job_failures;
mod job_metrics;
mod job_wakeups;
pub mod kubernetes_compliance;
pub mod monitor_destination;
pub mod monitor_resources;
pub mod network_settings;
pub mod not_ported;
pub mod notices_on_their_way;
pub mod owed_notices;
pub mod owner_dispatch;
pub mod owner_words;
mod pg_queue;
mod queue_clock;
/// Whether a probe is behind, read by OneUptime Health too: kept in ou-admin,
/// which the checks are in, and named here as the jobs have always named it.
pub use ou_admin::probe_behind;
/// Dates as Node writes them: kept in ou-i18n, which the emails about an account are written
/// with too, and named here as the jobs have always named it.
pub use ou_i18n::node_dates;
pub mod process_registry;
pub mod queue_inspector;
pub mod queues;
pub mod receiving_coverage;
pub mod rotation;
pub mod run_history;
pub mod scheduled_job_records;
pub mod self_heartbeat;
pub mod stored_telemetry;
pub mod subscriber_webhook;
#[cfg(test)]
pub(crate) mod test_helpers;
#[cfg(any(test, feature = "testkit"))]
pub mod testing;
pub mod update_check;
pub mod uptime_precision;
pub mod user_notifications;
pub mod waiting_telemetry;
mod work_spans;
pub mod workspace_summary;

/// The executors of the catalog's jobs, organized by domain under
/// `src/executors/<domain>.rs`, each registering the jobs it runs in
/// [`register_executors`]. A job no file registers keeps the registry's
/// default; a job [`not_ported::NOT_PORTED_JOBS`] says is not ported is not
/// run, whatever is registered for it.
pub mod executors {
    pub mod ai_agent_status;
    pub mod ai_and_platform;
    mod clickhouse_pruning;
    pub mod code_fix_queue;
    pub mod credentials_at_rest;
    pub mod data_migration_markers;
    pub mod domain_sweeps;
    pub(crate) mod emails_to_all_users;
    pub mod finding_alerts;
    pub mod former_monitor_logs;
    pub mod health_record;
    pub(crate) mod incident_custom_fields;
    pub mod incidents;
    pub mod instance_capacity;
    pub mod instance_health_notification;
    pub mod llm_budgets;
    mod missed_calls;
    pub mod monitor_status_follow_up;
    pub mod monitor_status_timelines;
    pub mod monitors;
    pub(crate) mod new_resource_rules;
    pub mod on_call;
    pub(crate) mod owed_emails;
    pub mod owner_added;
    pub mod owner_event_words;
    pub mod owner_events;
    pub mod owner_notifications;
    pub mod platform_jobs;
    mod postmortem_mentions;
    pub mod probe_major_release;
    pub(crate) mod project_notices;
    pub mod public_note_notices;
    pub mod retention;
    pub mod runner_status;
    pub mod scheduled_maintenance;
    pub mod served_certificate;
    pub mod server_alert_card;
    pub mod server_alert_destinations;
    pub mod server_alert_subjects;
    pub mod server_alert_test;
    pub mod server_sending_states;
    pub mod shown_images;
    pub mod sign_in_settings_cleared;
    pub mod status_page_subscribers;
    pub mod status_pages;
    pub mod stored_checks;
    pub mod support;
    pub mod telemetry;
    mod told_by_email;
    mod unfinished_monitors;
    pub mod upgrade_reports;
    pub mod user_on_call_log;
    pub mod workspace_app_health;
    pub mod workspace_reaction_notes;
    pub mod workspace_summaries;
    pub mod workspace_user_groups;
}

pub use crate::backlog::{
    backlog_of, is_clickhouse_pushing_back, WorkerQueueBacklog, TELEMETRY_INSERT_BACKPRESSURE_KEY,
};
pub use crate::consumers::accepted_batches::{AcceptedBatch, AcceptedBatchIngest, BatchSource};
pub use crate::consumers::register_queue_consumers;
pub use crate::cron::{
    CacheServerAlertsCheckStore, OWN_CHECK_RUN_TTL, OWN_CHECK_SERVER_ALERTS_KEY,
};
pub use crate::driver::{DriverSettings, StalledJob, WorkerRunReport};
pub use crate::executors::support::{
    AutoImportRuleMonitors, BrandingSource, ExecutorDeps, InstallationHealthSource,
    OneUptimeBranding, RecordOnCallPolicyStarter, TelemetryImporter,
};
pub use crate::process_registry::PgProcessRegistry;
pub use crate::run_history::PgRunRecorder;

/// Registers `ou-workers`' executors on `registry`: one per domain of the
/// core catalog (plus dedicated per-job overrides), reading and writing
/// through `deps`. The domain crates (`ou-domain-incidents`,
/// `ou-domain-core`, `ou-telemetry-jobs`, `ou-domain-platform`) then register
/// their own per-job executors over them (`registry.register_job(...)`).
/// Registering an executor does not make a job run: one that
/// [`not_ported::NOT_PORTED_JOBS`] says is not ported is neither scheduled
/// nor run.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    executors::on_call::register(registry, deps);
    executors::incidents::register(registry, deps);
    executors::status_pages::register(registry, deps);
    executors::monitors::register(registry, deps);
    executors::telemetry::register(registry, deps);
    executors::new_resource_rules::register(registry, deps);
    executors::ai_and_platform::register(registry, deps);
    executors::owner_notifications::register(registry, deps);
    executors::project_notices::register(registry, deps);
    executors::public_note_notices::register(registry, deps);
    consumers::probe_offline::register_notice(registry, deps);
    executors::domain_sweeps::register(registry, deps);
    executors::scheduled_maintenance::register(registry, deps);
    executors::user_on_call_log::register(registry, deps);
    executors::owed_emails::register(registry, deps);
    executors::emails_to_all_users::register(registry, deps);
    executors::former_monitor_logs::register(registry, deps);
    owed_notices::register_notice::<owed_notices::ProjectOwnersEmail>(registry, deps);
}

use crate::catalog::DomainExecutorRegistry;
use crate::execution::BootError;
use crate::owner_dispatch::OwnerDispatchError;
use ou_jobs::JobError;
pub use ou_runtime::app_metrics::worker::QueueSizes;
use thiserror::Error;

// ============================================================================
// Errors
// ============================================================================

/// Errors surfaced by [`WorkerRuntime`] and queue backends.
#[derive(Debug, Error)]
pub enum WorkerError {
    /// Queue storage operation failed.
    #[error("worker queue error: {0}")]
    Queue(String),
    /// The queue's database was not reached or gave no answer: the same may go through a moment
    /// later.
    #[error("worker queue error: {0}")]
    Unanswered(String),
    /// Boot readiness or migration gate failed.
    #[error(transparent)]
    Boot(#[from] BootError),
    /// Worker attempted to pull jobs before the boot gate opened.
    #[error("worker boot gate is closed; datastores and boot migrations must complete first")]
    BootGateClosed,
    /// Invalid cron schedule encountered.
    #[error(transparent)]
    CronParse(#[from] ou_model_hooks::cron::CronParseError),
    /// Owner notification dispatch error.
    #[error(transparent)]
    OwnerDispatch(#[from] OwnerDispatchError),
}

impl From<JobError> for WorkerError {
    fn from(error: JobError) -> Self {
        if error.may_pass() {
            Self::Unanswered(error.to_string())
        } else {
            Self::Queue(error.to_string())
        }
    }
}
