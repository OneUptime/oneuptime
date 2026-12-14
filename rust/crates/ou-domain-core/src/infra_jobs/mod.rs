//! The background jobs of the infrastructure, virtualization, network, cloud and device
//! management inventories, and of packet captures, as Node's Workers feature set runs them
//! (`App/FeatureSet/Workers/Jobs/...`). Each is an executor of the `ou-workers` catalog job
//! of Node's name, reading and writing through the worker's stores ([`ExecutorDeps`]). The
//! server puts them on its executors with [`register_executors`].
//!
//! - [`packet_capture`]: the two clocks of a packet capture, `PacketCapture:FailStaleCaptures`
//!   and `PacketCapture:DeleteExpiredCaptures`.

pub mod packet_capture;

use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::ExecutorDeps;

/// Puts the jobs of this module on the worker's executors, reading and writing through
/// `deps`.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    packet_capture::register_executors(registry, deps);
}
