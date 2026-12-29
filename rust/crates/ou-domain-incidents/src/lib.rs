//! Incident, Alert, Episode, SLA, Grouping, Postmortem, and On-Call Duty Policy domain logic
//! and Axum HTTP routers (`ou-domain-incidents`): Schedules, DST Rotations, Restrictions,
//! Skip/Cover Overrides, Escalation Chain Execution, and Mobile App On-Call Contract.

// The future of a hook holds everything that follows a new record, deeper than rustc looks unasked.
#![recursion_limit = "256"]

mod ai_activity;
pub mod ai_outcomes_data_security;
pub mod ai_tool_reads;
pub mod call_keypad;
pub mod call_transcripts;
pub mod custom_channel_actions;
pub mod domain_jobs;
pub mod draft_context;
pub mod draft_prompts;
mod episode_causes;
pub mod escalation;
pub mod fire_drill;
pub mod grouping;
mod holiday_calendar_reads;
pub mod hooks;
pub mod incidents_api;
pub mod link_pages;
pub mod live_ai;
pub mod live_notifications;
mod maintenance_phase;
pub mod maintenance_schedule;
pub mod monitor_pause;
mod next_reminders;
pub mod node_dates;
pub mod on_call_duty;
pub mod on_call_page;
pub mod on_their_way;
pub mod oncall_api;
pub mod owner_reminders;
pub mod owner_rule_preview;
pub mod page_links;
mod page_words;
pub mod paging_feed;
pub mod pg;
pub mod policy_runs;
pub mod postmortem;
pub mod postmortem_drafts;
mod postmortem_note_action_items;
pub mod public_note_approvals;
#[cfg(test)]
mod pure_helpers_coverage_tests;
pub mod readiness;
pub mod record_access;
pub mod record_locks;
pub mod record_on_call;
pub mod responders;
mod rule_entries;
pub mod rule_run;
pub mod rules;
pub mod schedule_layers_save;
pub mod schedule_math;
pub mod setup_health;
#[cfg(test)]
mod wave11_unit_sweep_tests;
#[cfg(test)]
mod wave13_unit_api_and_store_tests;

pub mod sla;
pub mod sla_breach_notice;
pub mod sla_note_reminder;
pub mod state;
pub mod state_timeline;
pub mod subscriber_audience;
#[cfg(feature = "testing")]
pub mod testing;
pub mod video_call_messages;
pub mod who_is_told;

pub use live_ai::LiveAiDraftProvider;
pub use live_notifications::LiveNotificationDispatcher;

use axum::Router;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::ExecutorDeps;
use state::IncidentsDomainState;
use std::sync::Arc;

/// Builds the combined Axum router mounting all Wave 3 (Incidents/Alerts/Episodes/Postmortems)
/// and Wave 4 (On-Call Policies/Schedules/Overrides/Escalations/Mobile) custom HTTP routes.
pub fn build_router(state: Arc<IncidentsDomainState>) -> Router {
    Router::new()
        .merge(incidents_api::router(Arc::clone(&state)))
        .merge(oncall_api::router().with_state(Arc::clone(&state)))
        .merge(setup_health::router().with_state(state))
}

/// Puts every job this crate runs on the worker's executors, reading and writing through
/// `deps`: the on-call policy runs' ([`policy_runs`]) and domain lifecycle overrides
/// ([`domain_jobs`]).
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    policy_runs::register_executors(registry, deps);
    domain_jobs::register_executors(registry, deps);
}
