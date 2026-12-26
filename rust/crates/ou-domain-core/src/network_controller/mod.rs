//! Network controller connections: Cisco Meraki organizations, read every few minutes
//! ([`runner::ControllerReader`]). A read stores the traffic Meraki measured, fills in what it
//! says each device is, keeps what is plugged into what, and says how it went.

pub(crate) mod appliances;
pub mod clients;
pub mod inventory;
pub mod links;
pub mod matching;
pub mod meraki;
pub(crate) mod name_likeness;
pub mod reader;
pub mod runner;
pub(crate) mod saved_settings;
pub mod store;
pub mod summary;
pub mod topology;
pub mod usage;
