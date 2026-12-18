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
//!
//! What a monitor's criteria open - their incidents and alerts, the rules that make them
//! private, label them, give them owners, match their on-call rules, declare an incident from
//! an alert and group them into episodes - is the rest of the resolve, not here yet: Setup
//! Health refuses an answer it would change (`setup_health::NOT_SERVED_CHAINS`) until it is.

pub mod context;
pub mod levels;
pub mod model;
pub mod paging;
pub mod people;
