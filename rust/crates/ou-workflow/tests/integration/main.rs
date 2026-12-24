//! Consolidated integration tests for `ou-workflow` (#15509).

mod approval_store;
mod coverage_live_pg_and_runtime;
mod coverage_steps_and_integrations;
mod debug_redaction;
mod live_stores_and_executor;
mod model_store;
mod oauth2_token;
mod record_events;
mod resume_state;
mod scheduled_runs;
mod send_email_step;
mod template_oauth_suite;
mod templates;
mod workflow_api_parity;
mod workflow_api_suite;
mod workflow_approvals;
mod workflow_child_runs;
mod workflow_engine_suite;
mod workflow_hooks;
mod workflow_outbound_steps;
mod workflow_parity_wave2;
mod workflow_run_access;
mod workflow_run_records;
mod workflow_store;
mod workflow_suite;
mod workflows_switched_off;
