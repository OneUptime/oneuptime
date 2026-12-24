//! Bringing devices in: what a discovery scan found, or a router and a network controller
//! reported, made into network devices with their monitors (OneUptime issues #3378, #14740).
//!
//! - [`start`] checks what a person asks for and queues it, [`runner`] brings it in as them,
//!   and [`store`] keeps where it is;
//! - [`auto_import`] imports what the project's auto import rules take of each scan, and
//!   [`rule_monitors`] tells which monitors a rule's devices have from its template;
//! - [`hosts`], [`names`], [`details`] and [`vendor`] say what a host is and what device is
//!   made of it, [`name_upgrades`] gives a device the better name a later scan finds;
//! - `routes` answers the Dashboard's requests about all of them;
//! - [`devices`] tells which device an address is to a probe, as sites number their networks
//!   alike, and `other_networks` takes off a device what the scans of others left on it;
//!   [`make`] makes what is missing, under the locks of [`lock`].

pub mod auto_import;
pub mod details;
pub mod devices;
pub mod hosts;
pub mod make;
pub mod model;
pub mod name_upgrades;
pub mod names;
mod other_networks;
pub(crate) mod routes;
pub mod rule_monitors;
pub mod runner;
pub mod start;
pub mod store;
pub mod vendor;
