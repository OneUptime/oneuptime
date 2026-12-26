//! Consolidated integration tests for `ou-workers` (#15509).

mod basic_cron_and_standby;
mod chats_told_late;
mod cron_and_stagger;
mod cron_lock_keeping;
mod dashboard_links;
mod execution_and_leases;
mod job_traces;
mod message_log_workflows;
mod not_ported;
mod owner_and_user_notifications_parity;
mod owner_dispatch_and_runtime;
mod owner_notification_words;
mod owner_probe_on_postgres;
mod process_registry;
mod queue_consumers;
mod queues_and_config;
mod run_history;
mod scheduled_run_outcomes;
mod unknown_jobs;
mod workflows_of_change;
mod xcp_ng_probe_events;
