//! The work a probe runs on demand, as Node's services check and fill it in when it is asked
//! for, and wake the probe for: a network device's diagnostics (`NetworkDeviceDiagnosticService`)
//! and packet captures (`PacketCaptureService`).
//!
//! [`register_probe_work_hooks`] registers them, with the server's Valkey to wake probes
//! through (`crate::probe_pending_work`).

pub mod diagnostics;
pub mod packet_captures;

use ou_cache::CacheBackend;
use ou_db_pg::{HookRegistryError, PgHookRegistry};
use std::sync::Arc;

/// Registers the on-demand probe work's hooks; `cache` is where probes are told work waits.
pub fn register_probe_work_hooks(
    registry: &mut PgHookRegistry,
    cache: Option<Arc<dyn CacheBackend>>,
) -> Result<(), HookRegistryError> {
    registry.register(
        "NetworkDeviceDiagnostic",
        Arc::new(diagnostics::NetworkDeviceDiagnosticHooks::new(
            cache.clone(),
        )),
    )?;
    registry.register(
        "PacketCapture",
        Arc::new(packet_captures::PacketCaptureHooks::new(cache)),
    )?;
    Ok(())
}
