//! The jobs that run on-call policies' runs (`OnCallDutyPolicyExecutionLog`) on the workers, as
//! Node's `Jobs/OnCallDutyPolicyExecutionLog` run them (#14051):
//!
//! - [`stuck`]: `TimeoutStuckExecutions`, which hands a run whose start never finished to its
//!   escalation, and ends a direct page or a test page that never started.
//!
//! What they keep in Valkey while a run pages is kept under Node's keys, in Node's JSON
//! ([`in_flight`]), and what they write to a run is written as Node writes it ([`runs`]), so a
//! run either server's workers started is settled by either. The server runs them through
//! [`register_executors`] ([`jobs`]).

pub mod in_flight;
pub mod jobs;
pub mod runs;
pub mod stuck;

pub use jobs::register_executors;
