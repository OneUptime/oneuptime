//! Native Rust OneUptime Probe library (`ou-probe`).
//!
//! Replaces `packages/Probe` with a memory-safe, zero-unsafe, single-binary Rust
//! probe daemon covering the control-plane protocol, response batcher, HTTP/network/
//! SSL/DNS/DNSSEC/Domain/StatusPage/Database/SNMP/CustomCode/Synthetic monitors,
//! and passive SNMP Trap / Syslog / NetFlow / IPFIX / sFlow receivers.

pub mod agentless;
pub mod batcher;
pub mod check_slots;
pub mod client;
pub mod config;
pub mod cron_runs;
pub mod daemon;
pub mod data_observability;
pub mod data_security;
#[cfg(test)]
mod database_certificate_tests;
mod device_poll_places;
pub mod discovery;
#[cfg(test)]
mod docs_tests;
pub mod host;
pub mod ingress;
pub mod interface_addresses;
pub mod monitors;
#[cfg(test)]
mod mysql_login_tests;
pub mod network_device;
pub mod openstack;
pub mod outbound_proxy;
pub mod packet_capture;
pub mod pending_work;
pub mod pinned_tls;
mod private_network;
pub mod proxy_tunnel;
pub mod receivers;
pub mod recent_problems;
pub(crate) mod registration;
pub mod self_telemetry;
pub mod server_busy;
#[cfg(test)]
mod server_of_release_18_tests;
pub mod storage_array;
#[cfg(test)]
pub(crate) mod test_support;
pub mod trusted_ca;
pub(crate) mod unreadable;
pub mod vmware;
mod watched_body;
pub mod wire;
pub mod xcp_ng;

#[cfg(any(test, feature = "testkit"))]
pub use registration::LONGEST_REGISTRATION_WAIT;
