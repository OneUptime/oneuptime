//! The jobs that run on-call policies' runs (`OnCallDutyPolicyExecutionLog`) on the workers, as
//! Node's `Jobs/OnCallDutyPolicyExecutionLog` run them (#14051):
//!
//! - [`execute_pending`]: `ExecutePendingExecutions`, which advances due policy runs across
//!   users, teams, schedules, overrides, and policy repeats, wakes off-hours `Waiting` runs,
//!   stops runs whose records are already handled, coordinates via Valkey `OnCallLevelsInFlight`,
//!   and refreshes live Slack/Teams messages.
//! - [`run_starter`]: pages a run's first level as soon as the run is written, for which
//!   `ExecutePendingExecutions` is the safety net.
//! - [`page_again`]: `PageAgainAfterAcknowledgementTimeout`, which recovers stale Valkey
//!   `PageAgainClaim` entries, atomically claims expired acknowledgement timeouts, and creates
//!   and dispatches page-again runs (re-paging the acknowledger and current on-call responders).
//!   `acknowledgement_clocks` starts those timeouts.
//! - `page_endings`: which runs and pages an acknowledged record ends, and which only an
//!   answer does.
//! - `retries`: when a run's step or a person's page that failed is tried again, and what it says
//!   once it ran out of tries.
//! - `run_wait`: until when a run waits to page, why, and how it says so.
//! - [`stuck`]: `TimeoutStuckExecutions`, which hands a run whose start never finished to its
//!   escalation, and ends a direct page or a test page that never started.
//! - [`run_message`]: the chat message that follows a run, read and put into words.
//!
//! What they keep in Valkey while a run pages is kept under Node's keys, in Node's JSON
//! ([`in_flight`]), and what they write to a run is written as Node writes it ([`runs`]), so a
//! run either server's workers started is settled by either. The server runs them through
//! [`register_executors`] ([`jobs`]).
//!
//! `policy_notices` tells people that a policy pages them from now on, or no longer does;
//! `joined_and_left` reads what somebody who joins the project or a team, or leaves one, is told;
//! `rule_reach` reads whom an escalation rule pages now, and through which of its rows;
//! `policy_rosters` keeps who is on call in a schedule, for the schedule and for each policy;
//! `without_cover` finds whoever stays on call because their cover is no member of the project;
//! `on_call_time` keeps how long people are on call.

pub(crate) mod acknowledgement_clocks;
pub mod ai_holds;
pub mod chat_people;
pub mod chat_text;
pub mod execute_pending;
pub mod handoff_posts;
pub mod in_flight;
pub mod jobs;
pub mod page_again;
pub(crate) mod page_endings;
pub(crate) mod retries;
mod rounds;
pub mod run_message;
pub mod run_starter;
pub(crate) mod run_wait;
pub mod runs;
pub mod schedule_handoff;
pub mod schedule_roster;
pub mod severity_rule_backfill;
pub mod shift_materializer;
pub mod shift_reminders;
pub mod stuck;
pub mod undelivered_level;
pub mod user_on_call_pending;

// Who hears that a policy pages them from now on, or no longer does.
pub(crate) mod joined_and_left;
pub(crate) mod on_call_time;
pub(crate) mod policy_notices;
pub(crate) mod policy_rosters;
pub(crate) mod resolved_shifts;
pub(crate) mod rule_reach;
mod without_cover;

pub use jobs::register_executors;
pub use run_message::RunMessageRefresher;
