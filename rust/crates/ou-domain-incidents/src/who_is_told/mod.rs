//! Who is told when a monitor goes down (`WhoIsToldService`, #6810), as Setup Health reads it:
//! every monitor's chain at once, for breaks only (`resolveProject`), and the places each chain
//! stops short of a person.
//!
//! - [`model`]: the shape of a chain and the breaks worked out of it (`Types/Monitor/WhoIsTold`).
//! - [`context`]: what every monitor of a project shares, read once (`readProjectContext`).
//! - [`levels`]: who a policy's escalation levels reach right now (`OnCallTestPageService`).
//! - [`people`]: how a page of a kind and severity reaches one person (`getPersonPreview`, the
//!   fallback, Readiness).
//! - [`paging`]: the policies a page runs, and whom each reaches (`resolvePaging`).
//! - [`criteria`]: what a monitor's criteria say they open, at which severity, with which
//!   words (`getMonitorCriteria`, `pickSeverity`, `MonitorRecordText`).
//! - [`oncall_rules`]: which incident and alert on-call rules match what opens.
//! - [`resolve`]: every monitor's chain at once (`resolveProject`).
//!
//! The rules that make what opens private, label it and give it owners, the owners no Created
//! email reaches, the incident an alert incident rule declares and the episode a grouping rule
//! opens are the rest of the resolve, not here yet: Setup Health refuses an answer a chain
//! would change (`setup_health::NOT_SERVED_CHAINS`) until they are.

pub mod context;
pub mod criteria;
pub mod levels;
pub mod model;
pub mod oncall_rules;
pub mod paging;
pub mod people;
pub mod resolve;
