//! Unified OneUptime native Rust agent library (`ou-agent`).
//!
//! Consolidates the legacy Infrastructure, Docker, Podman, Docker Swarm,
//! Proxmox, Kubernetes Log Tailer, Kubernetes Cost, Kubernetes AI, Host AI,
//! and Resource AI agents into a single zero-unsafe modular crate.

pub mod config;
pub mod containers;
pub mod framework;
pub mod health;
pub mod host;
pub mod k8s_ai;
pub mod k8s_cost;
pub mod k8s_logs;
pub mod kubectl_guard;
pub mod otlp;
pub mod proxmox;
pub mod redact;
pub mod resource_ai;
pub mod severity;

use crate::config::CollectorKind;
use crate::containers::{ContainerCollector, DockerSwarmCollector};
use crate::framework::CollectorRegistry;
use crate::host::HostCollector;
use crate::k8s_ai::K8sAiCollector;
use crate::k8s_cost::K8sCostCollector;
use crate::k8s_logs::K8sLogsCollector;
use crate::proxmox::ProxmoxCollector;
use crate::resource_ai::{HostAiCollector, ResourceAiCollector};
use std::sync::Arc;

/// Builds a [`CollectorRegistry`] populated with all 10 production collectors:
/// `host`, `docker`, `podman`, `docker-swarm`, `proxmox`, `host-ai`,
/// `k8s-logs`, `k8s-cost`, `k8s-ai`, and `resource-ai`.
pub fn build_default_registry() -> CollectorRegistry {
    let mut registry = CollectorRegistry::new();
    registry.register(CollectorKind::Host, Arc::new(HostCollector::new()));
    registry.register(
        CollectorKind::Docker,
        Arc::new(ContainerCollector::docker()),
    );
    registry.register(
        CollectorKind::Podman,
        Arc::new(ContainerCollector::podman()),
    );
    registry.register(
        CollectorKind::DockerSwarm,
        Arc::new(DockerSwarmCollector::new()),
    );
    registry.register(CollectorKind::Proxmox, Arc::new(ProxmoxCollector::new()));
    registry.register(CollectorKind::HostAi, Arc::new(HostAiCollector::new()));
    registry.register(CollectorKind::K8sLogs, Arc::new(K8sLogsCollector::new()));
    registry.register(CollectorKind::K8sCost, Arc::new(K8sCostCollector::new()));
    registry.register(CollectorKind::K8sAi, Arc::new(K8sAiCollector::new()));
    registry.register(
        CollectorKind::ResourceAi,
        Arc::new(ResourceAiCollector::new()),
    );
    registry
}

/// Helpers shared by the collector test suites.
#[cfg(test)]
pub(crate) mod test_support {
    use std::io;
    use tempfile::NamedTempFile;
    use tracing::subscriber::DefaultGuard;

    /// Captures this thread's `tracing` output (DEBUG and above) until dropped, so
    /// tests can assert on what a code path logged.
    pub(crate) struct LogCapture {
        _guard: DefaultGuard,
        file: NamedTempFile,
    }

    impl LogCapture {
        pub(crate) fn start() -> io::Result<Self> {
            let file = NamedTempFile::new()?;
            let subscriber = tracing_subscriber::fmt()
                .with_max_level(tracing::Level::DEBUG)
                .with_ansi(false)
                .with_writer(file.reopen()?)
                .finish();
            Ok(Self {
                _guard: tracing::subscriber::set_default(subscriber),
                file,
            })
        }

        /// Everything logged since `start`.
        pub(crate) fn text(&self) -> io::Result<String> {
            std::fs::read_to_string(self.file.path())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SUPPORTED_COLLECTORS;

    #[test]
    fn default_registry_contains_all_ten_collectors() -> Result<(), Box<dyn std::error::Error>> {
        let reg = build_default_registry();
        for &name in SUPPORTED_COLLECTORS {
            let kind: CollectorKind = name.parse()?;
            let collector = reg.get(kind).ok_or("missing collector")?;
            assert_eq!(collector.name(), name);
        }
        Ok(())
    }
}
