//! Moving over from another tool (`ToolImport`): a person pastes a read-only
//! key of their tool (with its address, for Grafana OnCall) and a worker reads
//! the tool, or uploads an Uptime Kuma file and the server reads it at once.
//! The person sees what each thing becomes and ticks what to bring over, and a
//! worker makes it through the same creates every API request goes through,
//! reporting on every item.

pub mod adapters;
pub mod address_transport;
pub mod applier;
pub mod catalog;
pub mod http;
pub mod json_text;
pub mod monitor_mapping;
pub mod monitors;
pub mod planner;
pub mod policy_waits;
pub mod runs;
pub mod schedule_rules;
pub mod state;
pub mod support;
pub mod timezones;
pub mod types;
pub mod worker;
