//! Monitoring (#13706): what Node's probe API and monitor evaluator do, over
//! Node's own tables.
//!
//! - [`probe_store`]: the probes' side of the database (`ProbeService`,
//!   `MonitorProbeService`, `MonitorTestService`): a probe's key, registration
//!   and heartbeat in `Probe`, and the claim that hands a probe its due
//!   monitors from `MonitorProbe` (locks, next-ping times, the fetch limit).
//! - [`claimed_monitor`]: a claimed monitor as its probe gets it
//!   (`ClaimedMonitor`), with [`retry_hints`] (`MonitorStepRetryHints`).
//! - [`schedule`]: when a monitor is next due (`monitoringInterval`).
//! - [`criteria_filter_values`]: the values of a monitor's criteria, read as OneUptime writes
//!   them (`CriteriaFilterValues`).
//! - [`ingest_jobs`]: the monitor reports ou-ingest queues, taken off the
//!   queue and applied (`ProcessProbeIngest`), with [`url_in_text`]
//!   (`MonitorUrlInText`).
//! - [`evaluator`]: a check applied to its monitor (`MonitorResource`): its
//!   status, and the incidents and alerts its criteria open and resolve
//!   ([`records`]: `MonitorIncident`, `MonitorAlert`), titled from the
//!   criteria's templates ([`record_text`]: `MonitorRecordText`).
//! - [`edge`]: what the ingest endpoint reads of a monitor's key before it
//!   answers (`IncomingRequestSecretGate.findMonitorAtEdge`, the Server
//!   monitor's key check), with [`incoming_signature`]
//!   (`IncomingRequestSignature`) and [`server_process_watch`]
//!   (`ServerProcessWatch`).

pub use ou_monitor_text::{evidence_redaction, json, record_text, subscription_confirmation};

pub mod active_hours;
mod anomaly;
pub mod check_secret_values;
pub mod claimed_monitor;
pub mod criteria;
pub mod criteria_bands;
pub mod criteria_filter_values;
pub use criteria::types as criteria_types;
pub mod device_names;
pub mod edge;
pub mod email_addresses;
mod email_threads;
mod evaluation_details;
mod evaluation_events;
pub mod evaluation_summary;
pub mod evaluator;
pub mod grouping;
mod handed_out_secrets;
pub mod heartbeat_state;
pub mod history;
pub mod incoming_email_sweep;
pub mod incoming_jobs;
pub mod incoming_request;
pub mod incoming_request_stores;
pub mod incoming_secrets;
pub mod incoming_signature;
pub mod infra_scoping;
pub mod ingest_jobs;
pub mod ingest_loss;
pub mod js_expression;
mod latest_arrivals;
pub mod lock_renewal;
pub mod maintenance_suppression;
pub mod metric_eval;
pub mod metric_formula;
mod metric_list;
pub mod metric_site;
mod metric_value;
pub mod metric_zero_fill;
pub mod monitor_keys;
pub mod monitor_log;
pub mod monitor_metrics;
mod monitor_sweep;
mod network_device_addresses;
pub mod network_device_hydration;
mod network_device_ping;
mod network_device_ports;
mod network_device_setup;
pub mod network_device_stale;
pub mod network_device_walk;
mod packed_series;
mod platform_filter_labels;
mod platform_metric_units;
pub mod probe_agreement;
pub mod probe_behind;
pub mod probe_extras;
pub mod probe_flow_syslog;
pub mod probe_refusal_alarm;
pub mod probe_secrets;
pub mod probe_step_gate;
pub mod probe_store;
pub mod probe_syslog_message;
/// When OneUptime itself was not receiving, read by the jobs that call probes and hosts
/// disconnected too: kept in ou-workers, and named here as the monitors have always named it.
pub use ou_workers::receiving_coverage;
pub mod receiving_heartbeat;
pub mod records;
mod requests_at_once;
#[cfg(any(test, feature = "testkit"))]
pub use requests_at_once::leave_no_room;
pub mod retry_hints;
mod root_cause;
pub mod schedule;
pub mod server_process_watch;
mod silent_series;
pub mod snmp_oid_list;
pub mod snmp_rates;
pub mod snmp_tables;
pub mod snmp_transceivers;
pub mod snmp_trap_queue;
pub mod snmp_trap_routing;
mod step_metrics;
mod stored_check;
pub mod syslog_device_matcher;
pub mod telemetry_monitor;
mod tries;
pub mod url_in_text;
pub mod waiting_messages;
pub mod waiting_records;
