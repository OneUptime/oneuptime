//! Moving over from another tool (`ToolImport`): a person pastes a read-only
//! key of PagerDuty, Opsgenie, incident.io, Splunk On-Call or Grafana OnCall
//! (with its address), a worker reads the tool, the person sees
//! what each thing becomes and ticks what to bring over, and a worker makes
//! it through the same creates every API request goes through, reporting on
//! every item. The tools whose readers are not ported are refused when they
//! are asked for (see [`adapters::is_supported`]).

pub mod adapters;
pub mod address_transport;
pub mod applier;
pub mod catalog;
pub mod http;
pub mod monitors;
pub mod planner;
pub mod runs;
pub mod schedule_rules;
pub mod state;
pub mod support;
pub mod timezones;
pub mod types;
pub mod worker;
