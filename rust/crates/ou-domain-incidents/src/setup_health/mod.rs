//! Setup Health (`SetupHealthAPI`, `SetupHealthService`, #6812): what in a project stops
//! people from being told when something breaks, or is worth fixing.
//!
//! [`model`] holds Node's rules, words and order of findings; [`schedule`] works out who is on
//! call in a schedule over the coming week.

pub mod model;
pub mod schedule;
