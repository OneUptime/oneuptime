//! How full a Kubernetes claim's or node's disk is, and when that needs someone
//! (Node's `KubernetesStorageHealth`).
//!
//! The ingest keeps the latest disk reading on the object's row: a claim's
//! filesystem as the kubelet measures it while a running pod mounts it, and a
//! node's root filesystem with, when it is a disk of its own, the filesystem that
//! holds its container images (the kubelet's imagefs).
//!
//! - A claim is nearly full from 80% used and almost out of space from 90%
//!   ([`KUBERNETES_STORAGE_USAGE_THRESHOLDS`]), by its bytes or its inodes.
//! - A disk that holds a node's container images is almost full from 85%
//!   ([`KUBERNETES_IMAGE_DISK_USAGE_THRESHOLDS`]), where the kubelet's defaults
//!   start garbage-collecting images and evicting pods; a root filesystem that
//!   holds no images is almost full at 90%.
//! - Only a fresh reading counts ([`KUBERNETES_STORAGE_READING_FRESH_MS`]).
//! - How fast a claim is filling comes from the row's baseline, a few hours back.
//!
//! Node's rows carry their `kind`; [`StorageRow`] does not, so the functions that
//! read it (a claim's reading falls back to `metricsUpdatedAt`) take it apart.

use crate::health::{HealthText, StorageRow};
use crate::js_builtins::{
    math_round, number_to_string, serialize_number, serialize_optional_number,
};
use crate::storage_usage::{
    format_storage_bytes, read_storage_number, storage_usage, storage_used_percent_figure,
    StorageUsage, StorageUsageInput, StorageUsageLevel, StorageUsageThresholds,
    DEFAULT_STORAGE_USAGE_THRESHOLDS,
};
use chrono::{DateTime, Utc};
use serde::Serialize;

/// `KUBERNETES_STORAGE_USAGE_THRESHOLDS`: the lines a claim is nearly full and
/// almost out of space at, and a node's root filesystem that holds no images.
pub const KUBERNETES_STORAGE_USAGE_THRESHOLDS: StorageUsageThresholds =
    DEFAULT_STORAGE_USAGE_THRESHOLDS;

/// `KUBERNETES_IMAGE_DISK_USAGE_THRESHOLDS`: the lines a disk that holds a node's
/// container images is nearly full and almost full at (80% and 85%).
pub const KUBERNETES_IMAGE_DISK_USAGE_THRESHOLDS: StorageUsageThresholds = StorageUsageThresholds {
    warning_percent: DEFAULT_STORAGE_USAGE_THRESHOLDS.warning_percent,
    critical_percent: 85.0,
    is_past_line_only: false,
};

/// `KUBERNETES_STORAGE_READING_FRESH_MS`: how long a disk reading still says how
/// full the disk is now, against the row's own clock.
pub const KUBERNETES_STORAGE_READING_FRESH_MS: i64 = 15 * 60 * 1000;

/// `KUBERNETES_VOLUME_FILL_MIN_WINDOW_MS`: the shortest window a fill rate is read
/// over.
pub const KUBERNETES_VOLUME_FILL_MIN_WINDOW_MS: i64 = 30 * 60 * 1000;

/// `KUBERNETES_VOLUME_FILL_MAX_WINDOW_MS`: the longest one; the ingest halves the
/// window once it reaches it.
pub const KUBERNETES_VOLUME_FILL_MAX_WINDOW_MS: i64 = 6 * 60 * 60 * 1000;

/// `KUBERNETES_VOLUME_FILL_HORIZON_MS`: further out than this, a projection from a
/// few hours of writes means little.
pub const KUBERNETES_VOLUME_FILL_HORIZON_MS: i64 = 30 * 24 * 60 * 60 * 1000;

/// `KUBERNETES_IMAGE_FS_DIFFERENCE_SHARE`: a node's image filesystem is a disk of
/// its own when its size, or the room left on it, differs from the root
/// filesystem's beyond this share of the root filesystem.
pub const KUBERNETES_IMAGE_FS_DIFFERENCE_SHARE: f64 = 0.01;

const HOUR_MS: f64 = 60.0 * 60.0 * 1000.0;
const DAY_MS: f64 = 24.0 * HOUR_MS;

// A claim's status: the words the shared storage bar's pill says.
const STATUS_NEARLY_FULL: &str = "Nearly full";
const STATUS_ALMOST_OUT_OF_SPACE: &str = "Almost out of space";
// A node's status: a node also has memory, CPU and pods to run out of.
const STATUS_DISK_NEARLY_FULL: &str = "Disk nearly full";
const STATUS_DISK_ALMOST_FULL: &str = "Disk almost full";

const REASON_USED_AND_FREE: &str = "{{percent}} used, {{free}} free";
const REASON_DISK_USED_AND_FREE: &str = "Disk {{percent}} used, {{free}} free";
const REASON_IMAGE_DISK_USED_AND_FREE: &str = "Image disk {{percent}} used, {{free}} free";
const REASON_INODES_USED: &str = "Inodes {{percent}} used";
const REASON_NO_FREE_INODES: &str = "No free inodes";
const REASON_FULL_WITHIN_AN_HOUR: &str = "Full in less than an hour";
const REASON_FULL_IN_HOURS: (&str, &str) = (
    "Full in about {{count}} hour",
    "Full in about {{count}} hours",
);
const REASON_FULL_IN_DAYS: (&str, &str) = (
    "Full in about {{count}} day",
    "Full in about {{count}} days",
);

/// `KubernetesStorageVerdict`: a disk that needs attention.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StorageVerdict {
    /// `level`: Warning or Critical, never Normal.
    pub level: StorageUsageLevel,
    /// `status`.
    pub status: HealthText,
    /// `reasons`: why, the fullest disk first.
    pub reasons: Vec<HealthText>,
}

/// `KubernetesVolumeFill`: how fast a claim is filling.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VolumeFill {
    /// `bytesPerDay`: how many bytes more are used each day, at the rate since
    /// the baseline.
    #[serde(serialize_with = "serialize_number")]
    pub bytes_per_day: f64,
    /// `msToFull`: how long until nothing more can be written at that rate;
    /// `None` when it is not filling.
    #[serde(serialize_with = "serialize_optional_number")]
    pub ms_to_full: Option<f64>,
}

/// `getKubernetesStorageMeasuredAt`: when the row's disk reading was taken - its
/// `latestVolumeMeasuredAt`, else for a claim (`kind` PersistentVolumeClaim) its
/// `metricsUpdatedAt`, which dates the rows written before the other existed.
pub fn kubernetes_storage_measured_at(
    kind: Option<&str>,
    row: &StorageRow,
) -> Option<DateTime<Utc>> {
    row.latest_volume_measured_at
        .or(if kind == Some("PersistentVolumeClaim") {
            row.metrics_updated_at
        } else {
            None
        })
}

/// `isKubernetesStorageReadingFresh`: the reading was taken no longer than
/// [`KUBERNETES_STORAGE_READING_FRESH_MS`] before the clock (epoch milliseconds:
/// the snapshot's time). A reading newer than the clock is fresh.
pub fn is_kubernetes_storage_reading_fresh(
    kind: Option<&str>,
    row: &StorageRow,
    clock_ms: i64,
) -> bool {
    kubernetes_storage_measured_at(kind, row).is_some_and(|measured_at| {
        clock_ms - measured_at.timestamp_millis() <= KUBERNETES_STORAGE_READING_FRESH_MS
    })
}

/// `getKubernetesVolumeUsage`: a claim's filesystem (or a node's root one, at a
/// claim's lines).
pub fn kubernetes_volume_usage(row: &StorageRow) -> Option<StorageUsage> {
    storage_usage(
        StorageUsageInput {
            capacity: row.latest_volume_capacity_bytes,
            available: row.latest_volume_available_bytes,
            used: None,
        },
        &KUBERNETES_STORAGE_USAGE_THRESHOLDS,
    )
}

/// `hasKubernetesSeparateImageFs`: whether a node's row holds a reading of an
/// image disk of its own (the ingest writes one only then).
pub fn has_kubernetes_separate_image_fs(row: &StorageRow) -> bool {
    read_storage_number(row.latest_image_fs_capacity_bytes).is_some_and(|capacity| capacity > 0.0)
}

/// `getKubernetesNodeRootDiskThresholds`: the image disk's lines (85%) unless the
/// node's images have a disk of their own.
pub fn kubernetes_node_root_disk_thresholds(row: &StorageRow) -> StorageUsageThresholds {
    if has_kubernetes_separate_image_fs(row) {
        KUBERNETES_STORAGE_USAGE_THRESHOLDS
    } else {
        KUBERNETES_IMAGE_DISK_USAGE_THRESHOLDS
    }
}

/// `getKubernetesNodeRootDiskUsage`: a node's root filesystem, at its own lines.
pub fn kubernetes_node_root_disk_usage(row: &StorageRow) -> Option<StorageUsage> {
    storage_usage(
        StorageUsageInput {
            capacity: row.latest_volume_capacity_bytes,
            available: row.latest_volume_available_bytes,
            used: None,
        },
        &kubernetes_node_root_disk_thresholds(row),
    )
}

/// `getKubernetesVolumeInodeUsage`.
pub fn kubernetes_volume_inode_usage(row: &StorageRow) -> Option<StorageUsage> {
    storage_usage(
        StorageUsageInput {
            capacity: row.latest_volume_inodes,
            available: row.latest_volume_inodes_free,
            used: None,
        },
        &KUBERNETES_STORAGE_USAGE_THRESHOLDS,
    )
}

/// `getKubernetesImageFsUsage`: a node's image filesystem, when it is a disk of
/// its own.
pub fn kubernetes_image_fs_usage(row: &StorageRow) -> Option<StorageUsage> {
    storage_usage(
        StorageUsageInput {
            capacity: row.latest_image_fs_capacity_bytes,
            available: row.latest_image_fs_available_bytes,
            used: None,
        },
        &KUBERNETES_IMAGE_DISK_USAGE_THRESHOLDS,
    )
}

/// `isSeparateKubernetesImageFs`: whether a node's image filesystem is a disk of
/// its own, from one scrape's readings of both. `None` when any reading is
/// missing or either capacity is not above zero; else a different capacity, or
/// room left that differs by more than [`KUBERNETES_IMAGE_FS_DIFFERENCE_SHARE`]
/// of the root filesystem.
pub fn is_separate_kubernetes_image_fs(
    root_capacity_bytes: Option<f64>,
    root_available_bytes: Option<f64>,
    image_capacity_bytes: Option<f64>,
    image_available_bytes: Option<f64>,
) -> Option<bool> {
    let root_capacity = root_capacity_bytes?;
    let image_capacity = image_capacity_bytes?;
    let root_available = root_available_bytes?;
    let image_available = image_available_bytes?;
    if root_capacity <= 0.0 || image_capacity <= 0.0 {
        return None;
    }
    if root_capacity != image_capacity {
        return Some(true);
    }
    Some(
        (root_available - image_available).abs()
            > root_capacity * KUBERNETES_IMAGE_FS_DIFFERENCE_SHARE,
    )
}

/// `getKubernetesVolumeFill`: the growth of a claim's used bytes between the
/// row's baseline and the latest reading. `None` without a baseline, or over less
/// than [`KUBERNETES_VOLUME_FILL_MIN_WINDOW_MS`].
pub fn kubernetes_volume_fill(kind: Option<&str>, row: &StorageRow) -> Option<VolumeFill> {
    let usage = kubernetes_volume_usage(row)?;
    let baseline_used = read_storage_number(row.latest_volume_used_baseline_bytes)?;
    let baseline_at = row.latest_volume_used_baseline_at?;
    let measured_at = kubernetes_storage_measured_at(kind, row)?;
    let window_ms = measured_at.timestamp_millis() - baseline_at.timestamp_millis();
    if window_ms < KUBERNETES_VOLUME_FILL_MIN_WINDOW_MS {
        return None;
    }
    // Exact: a window in milliseconds is far below 2^53.
    let bytes_per_ms = (usage.used - baseline_used) / window_ms as f64;
    Some(VolumeFill {
        bytes_per_day: bytes_per_ms * DAY_MS,
        ms_to_full: (bytes_per_ms > 0.0).then_some(usage.free / bytes_per_ms),
    })
}

/// `getKubernetesVolumeFillReason`: when a claim filling at its rate will be
/// full, as a reason ("Full in about 3 days"). `None` when it is not filling, or
/// would take longer than [`KUBERNETES_VOLUME_FILL_HORIZON_MS`].
pub fn kubernetes_volume_fill_reason(fill: Option<&VolumeFill>) -> Option<HealthText> {
    let ms_to_full = fill?.ms_to_full?;
    // `msToFull > HORIZON`: a NaN passes on, as it does in JavaScript.
    if ms_to_full > KUBERNETES_VOLUME_FILL_HORIZON_MS as f64 {
        return None;
    }
    if ms_to_full < HOUR_MS {
        return Some(HealthText::new(REASON_FULL_WITHIN_AN_HOUR));
    }
    if ms_to_full < 2.0 * DAY_MS {
        let hours = math_round(ms_to_full / HOUR_MS);
        // Math.max(1, hours).
        let hours = if hours.is_nan() || hours > 1.0 {
            hours
        } else {
            1.0
        };
        let (one, other) = REASON_FULL_IN_HOURS;
        return Some(HealthText::plural(one, other, hours));
    }
    let (one, other) = REASON_FULL_IN_DAYS;
    Some(HealthText::plural(
        one,
        other,
        math_round(ms_to_full / DAY_MS),
    ))
}

/// `worseLevel`.
fn worse_level(a: StorageUsageLevel, b: StorageUsageLevel) -> StorageUsageLevel {
    if a.rank() >= b.rank() {
        a
    } else {
        b
    }
}

/// `percentValue`: `"91%"`, whole and rounded down, as the bar writes it.
fn percent_value(usage: &StorageUsage) -> String {
    format!("{}%", number_to_string(storage_used_percent_figure(usage)))
}

/// `usedAndFree`.
fn used_and_free(template: &str, usage: &StorageUsage) -> HealthText {
    HealthText::with_values(
        template,
        [
            ("percent", percent_value(usage)),
            ("free", format_storage_bytes(usage.free)),
        ],
    )
}

/// `assessKubernetesVolumeClaimStorage`: a bound claim's disk, from a fresh
/// reading: nearly full at 80% used, almost out of space at 90%, by its bytes or
/// its inodes (no inode free is almost out of space). `None` when it has room,
/// or no fresh reading.
pub fn assess_kubernetes_volume_claim_storage(
    kind: Option<&str>,
    row: &StorageRow,
    clock_ms: i64,
) -> Option<StorageVerdict> {
    if !is_kubernetes_storage_reading_fresh(kind, row, clock_ms) {
        return None;
    }

    let space = kubernetes_volume_usage(row);
    let inodes = kubernetes_volume_inode_usage(row);
    let has_no_free_inode = inodes.is_some_and(|inodes| inodes.free <= 0.0);

    let space_level = space.map_or(StorageUsageLevel::Normal, |space| space.level);
    let inode_level = if has_no_free_inode {
        StorageUsageLevel::Critical
    } else {
        inodes.map_or(StorageUsageLevel::Normal, |inodes| inodes.level)
    };
    let level = worse_level(space_level, inode_level);
    if level == StorageUsageLevel::Normal {
        return None;
    }

    let space_reasons: Vec<HealthText> = space
        .filter(|_| space_level != StorageUsageLevel::Normal)
        .map(|space| used_and_free(REASON_USED_AND_FREE, &space))
        .into_iter()
        .collect();
    let inode_reasons: Vec<HealthText> = inodes
        .filter(|_| inode_level != StorageUsageLevel::Normal)
        .map(|inodes| {
            if has_no_free_inode {
                HealthText::new(REASON_NO_FREE_INODES)
            } else {
                HealthText::with_values(REASON_INODES_USED, [("percent", percent_value(&inodes))])
            }
        })
        .into_iter()
        .collect();

    let mut reasons = if inode_level.rank() > space_level.rank() {
        [inode_reasons, space_reasons].concat()
    } else {
        [space_reasons, inode_reasons].concat()
    };
    if let Some(fill_reason) =
        kubernetes_volume_fill_reason(kubernetes_volume_fill(kind, row).as_ref())
    {
        reasons.push(fill_reason);
    }

    Some(StorageVerdict {
        level,
        status: HealthText::new(if level == StorageUsageLevel::Critical {
            STATUS_ALMOST_OUT_OF_SPACE
        } else {
            STATUS_NEARLY_FULL
        }),
        reasons,
    })
}

/// `assessKubernetesNodeStorage`: a node's disks, from a fresh reading: its root
/// filesystem, and its image filesystem when that is a disk of its own, each at
/// its kubelet's lines, the fullest first. `None` when both have room, or no
/// fresh reading.
pub fn assess_kubernetes_node_storage(
    kind: Option<&str>,
    row: &StorageRow,
    clock_ms: i64,
) -> Option<StorageVerdict> {
    if !is_kubernetes_storage_reading_fresh(kind, row, clock_ms) {
        return None;
    }

    let mut disks: Vec<(StorageUsage, &str)> = Vec::new();
    if let Some(root) =
        kubernetes_node_root_disk_usage(row).filter(|root| root.level != StorageUsageLevel::Normal)
    {
        disks.push((root, REASON_DISK_USED_AND_FREE));
    }
    if let Some(image) =
        kubernetes_image_fs_usage(row).filter(|image| image.level != StorageUsageLevel::Normal)
    {
        disks.push((image, REASON_IMAGE_DISK_USED_AND_FREE));
    }
    if disks.is_empty() {
        return None;
    }

    // The fullest first; a tie keeps the root filesystem first, as a stable sort does.
    disks.sort_by(|(a, _), (b, _)| {
        b.used_percent
            .partial_cmp(&a.used_percent)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let level = disks
        .iter()
        .fold(StorageUsageLevel::Normal, |worst, (usage, _)| {
            worse_level(worst, usage.level)
        });

    Some(StorageVerdict {
        level,
        status: HealthText::new(if level == StorageUsageLevel::Critical {
            STATUS_DISK_ALMOST_FULL
        } else {
            STATUS_DISK_NEARLY_FULL
        }),
        reasons: disks
            .iter()
            .map(|(usage, template)| used_and_free(template, usage))
            .collect(),
    })
}

#[cfg(test)]
mod tests;
