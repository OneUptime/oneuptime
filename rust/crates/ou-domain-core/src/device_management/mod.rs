//! Device management connections: the phones, tablets and kiosks a project manages in Esper,
//! Microsoft Intune, Workspace ONE or SOTI MobiControl, read every few minutes
//! ([`runner::FleetReader`]). A read keeps each device as the service has it, the apps on it,
//! its host in Inventory, and how long since it checked in, which its alerts read.

pub mod api;
pub mod check_ins;
pub(crate) mod connected_already;
pub mod device;
pub mod esper;
pub(crate) mod gone;
pub mod hosts;
pub mod identity;
pub mod intune;
pub mod runner;
pub(crate) mod saved_settings;
pub mod session;
pub mod settings;
pub mod soti;
pub mod summary;
pub mod sync;
pub mod transport;
pub mod workspace_one;

pub use gone::{queue_what_was_left_open, CLOSE_WHAT_IS_LEFT_JOB};
