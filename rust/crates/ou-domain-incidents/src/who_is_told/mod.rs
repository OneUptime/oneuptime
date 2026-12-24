//! Who is told when a monitor goes down (`WhoIsToldService`, #6810), as Setup Health reads it:
//! every monitor's chain at once, for breaks only (`resolveProject`), and the places each chain
//! stops short of a person.
//!
//! - [`model`]: the shape of a chain and the breaks worked out of it (`Types/Monitor/WhoIsTold`).
//! - [`context`]: what every monitor of a project shares, read once (`readProjectContext`).
//! - [`levels`]: who a policy's escalation levels reach right now (`OnCallTestPageService`).
//! - [`targets`]: what brings a page to somebody, and why a target reaches nobody, in words.
//! - [`people`]: how a page of a kind and severity reaches one person (`getPersonPreview`, the
//!   fallback, Readiness).
//! - [`paging`]: the policies a page runs, and whom each reaches (`resolvePaging`).
//! - [`criteria`]: what a monitor's criteria say they open, at which severity, with which
//!   words (`getMonitorCriteria`, `pickSeverity`, `MonitorRecordText`).
//! - [`record_rules`]: the on-call, privacy, label, owner, grouping and alert incident rules
//!   of incidents and alerts, and which match what opens.
//! - [`plans`]: what its privacy and label rules do to it.
//! - [`owners`]: who owns it, and the owners no Created email reaches.
//! - [`episodes`]: the episode a grouping rule opens for it, and the episode rules that tell it.
//! - [`declarations`]: the incident an alert incident rule declares from an alert.
//! - [`resources`]: the hosts, clusters and services what opens is about besides its monitor,
//!   which owner and label rules inherit from (`MonitorResourceContext`).
//! - [`resolve`]: every monitor's chain at once (`resolveProject`).
//! - [`reader`]: the private records the chains would open that are hidden from one caller.
//! - [`for_model`]: a monitor's whole chain as OneUptime AI's `who_is_told` hands it to the model.

pub mod context;
pub mod criteria;
pub mod declarations;
pub mod episodes;
pub mod for_model;
pub mod levels;
pub mod model;
pub mod owners;
pub mod paging;
pub mod people;
pub mod plans;
pub mod reader;
pub mod record_rules;
pub mod resolve;
pub mod resources;
pub mod targets;
