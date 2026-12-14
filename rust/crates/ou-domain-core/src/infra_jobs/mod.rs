//! The background jobs of the infrastructure, virtualization, network, cloud and device
//! management inventories, and of packet captures, as Node's Workers feature set runs them
//! (`App/FeatureSet/Workers/Jobs/...`). Each is an executor of the `ou-workers` catalog job
//! of Node's name, reading and writing through the worker's stores ([`ExecutorDeps`]). The
//! server puts them on its executors with [`register_executors`].
//!
//! - [`connection_tests`]: the connection tests no probe will answer, failed every minute
//!   (`<Kind>:ExpireConnectionTests`).
//! - [`packet_capture`]: the two clocks of a packet capture, `PacketCapture:FailStaleCaptures`
//!   and `PacketCapture:DeleteExpiredCaptures`.

pub mod connection_tests;
pub mod packet_capture;

use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::ExecutorDeps;

/// Puts the jobs of this module on the worker's executors, reading and writing through
/// `deps`.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    connection_tests::register_executors(registry, deps);
    packet_capture::register_executors(registry, deps);
}
