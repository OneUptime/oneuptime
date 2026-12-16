//! What in a Kubernetes cluster needs someone, and how bad it is (Node's
//! `KubernetesHealth`): one set of rules for the ingest, which stores each object's
//! verdict (`KubernetesResource.healthSeverity`), and the routes that read it.

use chrono::{DateTime, Utc};
use serde_json::Value;

/// `KubernetesHealthSeverity`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// Broken, or about to be.
    Critical,
    /// Needs a look soon.
    Warning,
}

impl Severity {
    /// As the column stores it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Critical => "critical",
            Self::Warning => "warning",
        }
    }

    /// From the column.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "critical" => Some(Self::Critical),
            "warning" => Some(Self::Warning),
            _ => None,
        }
    }
}

/// `KubernetesStorageRow`: a claim's and a node's disk columns, as the metrics last
/// reported them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StorageRow {
    /// `latestVolumeCapacityBytes`.
    pub latest_volume_capacity_bytes: Option<f64>,
    /// `latestVolumeAvailableBytes`.
    pub latest_volume_available_bytes: Option<f64>,
    /// `latestVolumeInodes`.
    pub latest_volume_inodes: Option<f64>,
    /// `latestVolumeInodesFree`.
    pub latest_volume_inodes_free: Option<f64>,
    /// `latestImageFsCapacityBytes`.
    pub latest_image_fs_capacity_bytes: Option<f64>,
    /// `latestImageFsAvailableBytes`.
    pub latest_image_fs_available_bytes: Option<f64>,
    /// `latestVolumeMeasuredAt`.
    pub latest_volume_measured_at: Option<DateTime<Utc>>,
    /// `latestVolumeUsedBaselineBytes`.
    pub latest_volume_used_baseline_bytes: Option<f64>,
    /// `latestVolumeUsedBaselineAt`.
    pub latest_volume_used_baseline_at: Option<DateTime<Utc>>,
    /// `metricsUpdatedAt`.
    pub metrics_updated_at: Option<DateTime<Utc>>,
}

/// `KubernetesHealthRow`: an inventory row as the rules read it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HealthRow {
    /// `kind`.
    pub kind: Option<String>,
    /// `namespaceKey`.
    pub namespace_key: Option<String>,
    /// `name`.
    pub name: Option<String>,
    /// `phase`.
    pub phase: Option<String>,
    /// `isReady`.
    pub is_ready: Option<bool>,
    /// `hasMemoryPressure`.
    pub has_memory_pressure: Option<bool>,
    /// `hasDiskPressure`.
    pub has_disk_pressure: Option<bool>,
    /// `hasPidPressure`.
    pub has_pid_pressure: Option<bool>,
    /// `labels`.
    pub labels: Option<Value>,
    /// `ownerReferences` (`{items: [...]}`).
    pub owner_references: Option<Value>,
    /// `spec`, as the object parser stored it.
    pub spec: Option<Value>,
    /// `status`, as the object parser stored it.
    pub status: Option<Value>,
    /// `lastSeenAt`: the snapshot's own time, which every rule measures against.
    pub last_seen_at: Option<DateTime<Utc>>,
    /// `resourceCreationTimestamp`.
    pub resource_creation_timestamp: Option<DateTime<Utc>>,
    /// The disk columns.
    pub storage: StorageRow,
}

/// `getKubernetesHealthSeverity`: what the ingest stores as the row's
/// `healthSeverity`, measured against the row's `lastSeenAt` (else `now`).
pub fn health_severity(row: &HealthRow, now: DateTime<Utc>) -> Option<Severity> {
    let _ = (row, now);
    None
}
