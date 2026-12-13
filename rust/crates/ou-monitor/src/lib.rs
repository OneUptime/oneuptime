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

pub mod claimed_monitor;
pub mod criteria;
pub mod evaluator;
pub mod json;
pub mod probe_store;
pub mod retry_hints;
pub mod schedule;
