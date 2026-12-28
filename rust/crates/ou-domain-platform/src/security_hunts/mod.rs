//! Hunts: searches over a project's security events, saved with a name (Node's
//! `Types/SecurityEvent/SecurityHunt`, `Server/Utils/SecurityEvent/Hunts`).
//!
//! A team saves the questions it asks again and again - encoded PowerShell, admin sign-ins
//! from a new country, a known-bad domain - and opens any of them on the Events explorer. A
//! hunt can also run on a schedule: each run reads the events that arrived since the one
//! before, counts what its search finds in them as the person who set the schedule may read
//! them, keeps what it found, and tells the people and teams it names.
//!
//! - [`hunt`] has the schedules, time ranges, limits and words, chips, and the windows runs read.
//! - [`search`] compiles the Events search and chips on the server as the page compiles them.
//! - [`library`] has the Hunt Library's starters.
//! - [`scheduler`] is the job `SecurityHunts:RunScheduledHunts`.
//! - [`notifications`] is the job `SecurityHunts:SendNotification`, which tells a hunt's
//!   people and teams what a run found.
//!
//! A hunt's saves are checked and its schedule kept by its hooks
//! (`crate::security_data_hooks::security_hunt`).

pub mod hunt;
pub mod library;
pub mod notifications;
pub mod scheduler;
pub mod search;
