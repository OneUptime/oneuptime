//! Node's `KubernetesStorageHealth.test.ts`: when a Kubernetes claim's or node's
//! disk needs someone - the lines the claims list colours its bar at, read from
//! the disk reading the ingest keeps on the row, only while that reading is
//! fresh, with how fast a claim is filling.

use super::*;
use crate::storage_usage::read_storage_text;
use chrono::{DateTime, Duration, Utc};
use serde_json::json;

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
const MINUTE: i64 = 60 * 1000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// The clock the rules measure against: the snapshot's time.
fn clock() -> DateTime<Utc> {
    "2026-11-19T12:00:00.000Z"
        .parse::<DateTime<Utc>>()
        .unwrap_or_default()
}

fn clock_ms() -> i64 {
    clock().timestamp_millis()
}

fn ago(ms: i64) -> DateTime<Utc> {
    clock() - Duration::milliseconds(ms)
}

const PVC: Option<&str> = Some("PersistentVolumeClaim");
const NODE: Option<&str> = Some("Node");

/// A claim whose filesystem of `capacity_gib` GiB is `used_percent` used,
/// measured a minute ago.
fn claim_of(used_percent: f64, capacity_gib: f64) -> StorageRow {
    let capacity = capacity_gib * GIB;
    StorageRow {
        latest_volume_capacity_bytes: Some(capacity),
        latest_volume_available_bytes: Some(math_round(capacity * (1.0 - used_percent / 100.0))),
        latest_volume_measured_at: Some(ago(MINUTE)),
        ..StorageRow::default()
    }
}

fn claim(used_percent: f64) -> StorageRow {
    claim_of(used_percent, 100.0)
}

fn node(root_used_percent: f64) -> StorageRow {
    StorageRow {
        latest_volume_capacity_bytes: Some(100.0 * GIB),
        latest_volume_available_bytes: Some(math_round(
            100.0 * GIB * (1.0 - root_used_percent / 100.0),
        )),
        latest_volume_measured_at: Some(ago(MINUTE)),
        ..StorageRow::default()
    }
}

fn to_json<T: Serialize>(value: &T) -> serde_json::Value {
    serde_json::to_value(value).unwrap_or_default()
}

// --- the lines are the claims list's, from one definition ---

#[test]
fn nearly_full_at_80_almost_out_of_space_at_90_what_the_bar_draws() {
    assert_eq!(
        KUBERNETES_STORAGE_USAGE_THRESHOLDS,
        DEFAULT_STORAGE_USAGE_THRESHOLDS
    );
    assert_eq!(KUBERNETES_STORAGE_USAGE_THRESHOLDS.warning_percent, 80.0);
    assert_eq!(KUBERNETES_STORAGE_USAGE_THRESHOLDS.critical_percent, 90.0);
}

#[test]
fn a_claim_reads_the_level_the_claims_list_bar_does() {
    for (used_percent, level) in [
        (79.0, StorageUsageLevel::Normal),
        (80.0, StorageUsageLevel::Warning),
        (89.9, StorageUsageLevel::Warning),
        (90.0, StorageUsageLevel::Critical),
        (100.0, StorageUsageLevel::Critical),
    ] {
        let row = claim(used_percent);
        assert_eq!(
            kubernetes_volume_usage(&row).map(|usage| usage.level),
            Some(level),
            "{used_percent}"
        );
        // The same reading the list draws (getStorageUsage's defaults).
        let listed = storage_usage(
            StorageUsageInput {
                capacity: row.latest_volume_capacity_bytes,
                available: row.latest_volume_available_bytes,
                used: None,
            },
            &DEFAULT_STORAGE_USAGE_THRESHOLDS,
        );
        assert_eq!(
            listed.map(|usage| usage.level),
            Some(level),
            "{used_percent}"
        );
    }
}

// --- when a reading was taken, and whether it still counts ---

#[test]
fn the_readings_own_time_wins_and_a_claims_older_rows_date_it_by_metrics_updated_at() {
    let measured = ago(2 * MINUTE);
    let row = StorageRow {
        latest_volume_measured_at: Some(measured),
        metrics_updated_at: Some(ago(DAY)),
        ..claim(50.0)
    };
    assert_eq!(kubernetes_storage_measured_at(PVC, &row), Some(measured));
    let older = StorageRow {
        latest_volume_measured_at: None,
        metrics_updated_at: Some(ago(3 * MINUTE)),
        ..claim(50.0)
    };
    assert_eq!(
        kubernetes_storage_measured_at(PVC, &older),
        Some(ago(3 * MINUTE))
    );
}

#[test]
fn a_nodes_metrics_updated_at_moves_with_its_cpu_so_it_never_dates_the_disk() {
    let row = StorageRow {
        latest_volume_measured_at: None,
        metrics_updated_at: Some(ago(MINUTE)),
        ..node(50.0)
    };
    assert_eq!(kubernetes_storage_measured_at(NODE, &row), None);
}

#[test]
fn dates_that_arrive_as_text_read_as_the_same_time() {
    let text = "2026-11-19T11:59:00.000Z";
    let row = StorageRow {
        latest_volume_measured_at: text.parse::<DateTime<Utc>>().ok(),
        ..claim(50.0)
    };
    assert_eq!(kubernetes_storage_measured_at(PVC, &row), Some(ago(MINUTE)));
}

#[test]
fn fresh_for_fifteen_minutes_before_the_clock_and_when_newer_than_it() {
    assert_eq!(KUBERNETES_STORAGE_READING_FRESH_MS, 15 * MINUTE);
    let measured = |at: Option<DateTime<Utc>>| StorageRow {
        latest_volume_measured_at: at,
        ..claim(50.0)
    };
    assert!(is_kubernetes_storage_reading_fresh(
        PVC,
        &measured(Some(ago(15 * MINUTE))),
        clock_ms()
    ));
    assert!(!is_kubernetes_storage_reading_fresh(
        PVC,
        &measured(Some(ago(15 * MINUTE + 1))),
        clock_ms()
    ));
    // A reading that arrived after the last snapshot.
    assert!(is_kubernetes_storage_reading_fresh(
        PVC,
        &measured(Some(ago(-4 * MINUTE))),
        clock_ms()
    ));
    assert!(!is_kubernetes_storage_reading_fresh(
        PVC,
        &measured(None),
        clock_ms()
    ));
}

// --- a claim's disk ---

#[test]
fn a_claim_with_room_below_80_has_no_verdict() {
    assert_eq!(
        assess_kubernetes_volume_claim_storage(PVC, &claim(79.0), clock_ms()),
        None
    );
}

#[test]
fn a_claim_at_80_is_nearly_full_and_says_how_much_is_used_and_free() {
    let verdict = assess_kubernetes_volume_claim_storage(PVC, &claim(80.0), clock_ms());
    assert_eq!(
        to_json(&verdict),
        json!({
            "level": "warning",
            "status": { "text": "Nearly full" },
            "reasons": [{
                "text": "{{percent}} used, {{free}} free",
                "values": { "percent": "80%", "free": "20\u{a0}GiB" },
            }],
        })
    );
}

#[test]
fn a_claim_at_89_9_is_still_nearly_full_written_89() {
    let verdict = assess_kubernetes_volume_claim_storage(PVC, &claim(89.9), clock_ms());
    assert_eq!(
        verdict.as_ref().map(|verdict| verdict.level),
        Some(StorageUsageLevel::Warning)
    );
    assert_eq!(
        verdict
            .as_ref()
            .and_then(|verdict| verdict.reasons.first())
            .and_then(|reason| reason.value("percent")),
        Some("89%")
    );
}

#[test]
fn a_claim_at_90_is_almost_out_of_space() {
    let verdict = assess_kubernetes_volume_claim_storage(PVC, &claim_of(97.0, 50.0), clock_ms());
    assert_eq!(
        verdict.as_ref().map(|verdict| verdict.level),
        Some(StorageUsageLevel::Critical)
    );
    assert_eq!(
        verdict.as_ref().map(|verdict| to_json(&verdict.status)),
        Some(json!({ "text": "Almost out of space" }))
    );
    assert_eq!(
        verdict
            .as_ref()
            .and_then(|verdict| verdict.reasons.first())
            .map(to_json),
        Some(json!({
            "text": "{{percent}} used, {{free}} free",
            "values": { "percent": "97%", "free": "1.5\u{a0}GiB" },
        }))
    );
}

#[test]
fn a_stale_reading_flags_nothing_however_full() {
    let row = StorageRow {
        latest_volume_measured_at: Some(ago(2 * HOUR)),
        ..claim(99.0)
    };
    assert_eq!(
        assess_kubernetes_volume_claim_storage(PVC, &row, clock_ms()),
        None
    );
}

#[test]
fn no_reading_or_a_raw_block_device_with_none_has_nothing_to_say() {
    let row = StorageRow {
        latest_volume_measured_at: Some(ago(MINUTE)),
        ..StorageRow::default()
    };
    assert_eq!(
        assess_kubernetes_volume_claim_storage(PVC, &row, clock_ms()),
        None
    );
}

#[test]
fn with_space_left_but_no_inode_free_it_can_create_no_file() {
    let row = StorageRow {
        latest_volume_inodes: Some(1000.0),
        latest_volume_inodes_free: Some(0.0),
        ..claim(40.0)
    };
    let verdict = assess_kubernetes_volume_claim_storage(PVC, &row, clock_ms());
    assert_eq!(
        verdict.as_ref().map(|verdict| verdict.level),
        Some(StorageUsageLevel::Critical)
    );
    assert_eq!(
        verdict.as_ref().map(|verdict| to_json(&verdict.reasons)),
        Some(json!([{ "text": "No free inodes" }]))
    );
}

#[test]
fn its_inodes_nearly_used_up_read_as_nearly_full_by_their_own_share() {
    let row = StorageRow {
        latest_volume_inodes: Some(1000.0),
        latest_volume_inodes_free: Some(150.0),
        ..claim(50.0)
    };
    let verdict = assess_kubernetes_volume_claim_storage(PVC, &row, clock_ms());
    assert_eq!(
        verdict.as_ref().map(|verdict| verdict.level),
        Some(StorageUsageLevel::Warning)
    );
    assert_eq!(
        verdict.as_ref().map(|verdict| to_json(&verdict.reasons)),
        Some(json!([{ "text": "Inodes {{percent}} used", "values": { "percent": "85%" } }]))
    );
}

#[test]
fn the_worse_of_its_bytes_and_its_inodes_leads_and_both_are_said() {
    let row = StorageRow {
        latest_volume_inodes: Some(1000.0),
        latest_volume_inodes_free: Some(50.0),
        ..claim(84.0)
    };
    let verdict = assess_kubernetes_volume_claim_storage(PVC, &row, clock_ms());
    assert_eq!(
        verdict.as_ref().map(|verdict| verdict.level),
        Some(StorageUsageLevel::Critical)
    );
    let texts: Vec<&str> = verdict
        .as_ref()
        .map(|verdict| {
            verdict
                .reasons
                .iter()
                .map(|reason| reason.text.as_str())
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(
        texts,
        ["Inodes {{percent}} used", "{{percent}} used, {{free}} free"]
    );
}

#[test]
fn says_when_it_will_be_full_when_it_is_filling() {
    // 85% used now (85 GiB), 75 GiB five hours before: 10 GiB in 5 hours.
    let row = StorageRow {
        latest_volume_used_baseline_bytes: Some(75.0 * GIB),
        latest_volume_used_baseline_at: Some(ago(5 * HOUR + MINUTE)),
        ..claim(85.0)
    };
    let verdict = assess_kubernetes_volume_claim_storage(PVC, &row, clock_ms());
    assert_eq!(
        verdict.as_ref().map(|verdict| to_json(&verdict.reasons)),
        Some(json!([
            {
                "text": "{{percent}} used, {{free}} free",
                "values": { "percent": "85%", "free": "15\u{a0}GiB" },
            },
            {
                "text": "Full in about {{count}} hours",
                "plural": { "one": "Full in about {{count}} hour", "count": 8 },
            },
        ]))
    );
}

// --- how fast a claim is filling ---

#[test]
fn a_fill_needs_a_baseline_at_least_half_an_hour_before_the_reading() {
    assert_eq!(KUBERNETES_VOLUME_FILL_MIN_WINDOW_MS, 30 * MINUTE);
    assert_eq!(KUBERNETES_VOLUME_FILL_MAX_WINDOW_MS, 6 * HOUR);
    assert_eq!(kubernetes_volume_fill(PVC, &claim(85.0)), None);
    let row = StorageRow {
        latest_volume_used_baseline_bytes: Some(80.0 * GIB),
        latest_volume_used_baseline_at: Some(ago(MINUTE + 29 * MINUTE)),
        ..claim(85.0)
    };
    assert_eq!(kubernetes_volume_fill(PVC, &row), None);
}

#[test]
fn a_fill_is_the_growth_of_its_used_bytes_since_the_baseline() {
    let row = StorageRow {
        latest_volume_used_baseline_bytes: Some(89.0 * GIB),
        latest_volume_used_baseline_at: Some(ago(MINUTE + 2 * HOUR)),
        ..claim(90.0)
    };
    let fill = kubernetes_volume_fill(PVC, &row);
    // 1 GiB in 2 hours: 12 GiB a day, and 10 GiB free lasts 20 hours.
    let bytes_per_day = fill.map_or(f64::NAN, |fill| fill.bytes_per_day);
    assert!((bytes_per_day - 12.0 * GIB).abs() < 0.5, "{bytes_per_day}");
    let ms_to_full = fill.and_then(|fill| fill.ms_to_full).unwrap_or(f64::NAN);
    assert!(
        (ms_to_full - (20 * HOUR) as f64).abs() < 500.0,
        "{ms_to_full}"
    );
}

#[test]
fn a_claim_is_never_filling_while_it_shrinks_or_while_only_its_capacity_grew() {
    let shrinking = StorageRow {
        latest_volume_used_baseline_bytes: Some(90.0 * GIB),
        latest_volume_used_baseline_at: Some(ago(3 * HOUR)),
        ..claim(80.0)
    };
    let fill = kubernetes_volume_fill(PVC, &shrinking);
    assert!(fill.is_some());
    assert_eq!(fill.and_then(|fill| fill.ms_to_full), None);
    // Resized from 100 to 200 GiB: still 80 GiB used, so no growth.
    let resized = StorageRow {
        latest_volume_used_baseline_bytes: Some(80.0 * GIB),
        latest_volume_used_baseline_at: Some(ago(3 * HOUR)),
        ..claim_of(40.0, 200.0)
    };
    let fill = kubernetes_volume_fill(PVC, &resized);
    assert!(fill.is_some());
    assert_eq!(fill.and_then(|fill| fill.ms_to_full), None);
}

#[test]
fn full_in_reads_its_time_in_words() {
    let cases: [(i64, serde_json::Value); 5] = [
        (30 * MINUTE, json!({ "text": "Full in less than an hour" })),
        (
            HOUR + 10 * MINUTE,
            json!({
                "text": "Full in about {{count}} hours",
                "plural": { "one": "Full in about {{count}} hour", "count": 1 },
            }),
        ),
        (
            47 * HOUR,
            json!({
                "text": "Full in about {{count}} hours",
                "plural": { "one": "Full in about {{count}} hour", "count": 47 },
            }),
        ),
        (
            2 * DAY,
            json!({
                "text": "Full in about {{count}} days",
                "plural": { "one": "Full in about {{count}} day", "count": 2 },
            }),
        ),
        (
            DAY * 296 / 10,
            json!({
                "text": "Full in about {{count}} days",
                "plural": { "one": "Full in about {{count}} day", "count": 30 },
            }),
        ),
    ];
    for (ms_to_full, reason) in cases {
        let fill = VolumeFill {
            bytes_per_day: GIB,
            ms_to_full: Some(ms_to_full as f64),
        };
        assert_eq!(
            kubernetes_volume_fill_reason(Some(&fill)).map(|reason| to_json(&reason)),
            Some(reason)
        );
    }
}

#[test]
fn says_nothing_past_a_month_or_while_it_is_not_filling() {
    assert_eq!(KUBERNETES_VOLUME_FILL_HORIZON_MS, 30 * DAY);
    let past = VolumeFill {
        bytes_per_day: GIB,
        ms_to_full: Some((30 * DAY + 1) as f64),
    };
    assert_eq!(kubernetes_volume_fill_reason(Some(&past)), None);
    let shrinking = VolumeFill {
        bytes_per_day: -GIB,
        ms_to_full: None,
    };
    assert_eq!(kubernetes_volume_fill_reason(Some(&shrinking)), None);
    assert_eq!(kubernetes_volume_fill_reason(None), None);
}

// --- a node's disks ---

/// A node whose images have a disk of their own, 100 GiB with `image_free` free.
fn with_image_disk(root_used: f64, image_free: f64) -> StorageRow {
    StorageRow {
        latest_image_fs_capacity_bytes: Some(100.0 * GIB),
        latest_image_fs_available_bytes: Some(image_free),
        ..node(root_used)
    }
}

#[test]
fn its_root_filesystem_nearly_full_reads_disk_nearly_full() {
    assert_eq!(
        to_json(&assess_kubernetes_node_storage(
            NODE,
            &node(82.0),
            clock_ms()
        )),
        json!({
            "level": "warning",
            "status": { "text": "Disk nearly full" },
            "reasons": [{
                "text": "Disk {{percent}} used, {{free}} free",
                "values": { "percent": "82%", "free": "18\u{a0}GiB" },
            }],
        })
    );
}

#[test]
fn holding_the_images_it_is_almost_full_at_the_kubelets_85() {
    let verdict = assess_kubernetes_node_storage(NODE, &node(85.0), clock_ms());
    assert_eq!(
        verdict.as_ref().map(|verdict| verdict.level),
        Some(StorageUsageLevel::Critical)
    );
    assert_eq!(
        verdict.as_ref().map(|verdict| to_json(&verdict.status)),
        Some(json!({ "text": "Disk almost full" }))
    );
    assert_eq!(
        verdict.as_ref().map(|verdict| to_json(&verdict.reasons)),
        Some(json!([{
            "text": "Disk {{percent}} used, {{free}} free",
            "values": { "percent": "85%", "free": "15\u{a0}GiB" },
        }]))
    );
    assert_eq!(
        assess_kubernetes_node_storage(NODE, &node(84.0), clock_ms()).map(|verdict| verdict.level),
        Some(StorageUsageLevel::Warning)
    );
}

#[test]
fn holding_no_images_it_is_almost_full_at_its_own_eviction_line_90() {
    let level = |root_used: f64| {
        assess_kubernetes_node_storage(NODE, &with_image_disk(root_used, 90.0 * GIB), clock_ms())
            .map(|verdict| verdict.level)
    };
    assert_eq!(level(85.0), Some(StorageUsageLevel::Warning));
    assert_eq!(level(89.0), Some(StorageUsageLevel::Warning));
    assert_eq!(level(90.0), Some(StorageUsageLevel::Critical));
    let verdict =
        assess_kubernetes_node_storage(NODE, &with_image_disk(90.0, 90.0 * GIB), clock_ms());
    assert_eq!(
        verdict.map(|verdict| to_json(&verdict.status)),
        Some(json!({ "text": "Disk almost full" }))
    );
}

#[test]
fn an_image_disk_of_its_own_is_almost_full_at_85_the_fullest_disk_first() {
    let row = StorageRow {
        latest_image_fs_capacity_bytes: Some(500.0 * GIB),
        latest_image_fs_available_bytes: Some(75.0 * GIB),
        ..node(82.0)
    };
    let verdict = assess_kubernetes_node_storage(NODE, &row, clock_ms());
    assert_eq!(
        verdict.as_ref().map(|verdict| verdict.level),
        Some(StorageUsageLevel::Critical)
    );
    assert_eq!(
        verdict.as_ref().map(|verdict| to_json(&verdict.reasons)),
        Some(json!([
            {
                "text": "Image disk {{percent}} used, {{free}} free",
                "values": { "percent": "85%", "free": "75\u{a0}GiB" },
            },
            {
                "text": "Disk {{percent}} used, {{free}} free",
                "values": { "percent": "82%", "free": "18\u{a0}GiB" },
            },
        ]))
    );
}

#[test]
fn an_image_disk_alone_can_make_the_node_nearly_full() {
    let verdict =
        assess_kubernetes_node_storage(NODE, &with_image_disk(20.0, 18.0 * GIB), clock_ms());
    assert_eq!(
        verdict.map(|verdict| to_json(&verdict.status)),
        Some(json!({ "text": "Disk nearly full" }))
    );
}

#[test]
fn room_on_both_or_a_stale_reading_has_no_verdict() {
    assert_eq!(
        assess_kubernetes_node_storage(NODE, &node(60.0), clock_ms()),
        None
    );
    assert_eq!(
        assess_kubernetes_node_storage(NODE, &node(79.0), clock_ms()),
        None
    );
    let stale = StorageRow {
        latest_volume_measured_at: Some(ago(HOUR)),
        ..node(95.0)
    };
    assert_eq!(
        assess_kubernetes_node_storage(NODE, &stale, clock_ms()),
        None
    );
}

#[test]
fn the_image_disk_reads_from_its_own_columns() {
    assert_eq!(kubernetes_image_fs_usage(&node(50.0)), None);
    let row = StorageRow {
        latest_image_fs_capacity_bytes: read_storage_text("1099511627776"),
        latest_image_fs_available_bytes: read_storage_text("549755813888"),
        ..node(50.0)
    };
    assert_eq!(
        kubernetes_image_fs_usage(&row).map(|usage| usage.used_percent),
        Some(50.0)
    );
}

// --- the lines a node's disk is judged at (#10057) ---

#[test]
fn a_disk_that_holds_the_images_is_nearly_full_at_80_and_almost_full_at_85() {
    assert_eq!(
        KUBERNETES_IMAGE_DISK_USAGE_THRESHOLDS,
        StorageUsageThresholds {
            warning_percent: 80.0,
            critical_percent: 85.0,
            is_past_line_only: false,
        }
    );
    // The claims list keeps its own.
    assert_eq!(KUBERNETES_STORAGE_USAGE_THRESHOLDS.warning_percent, 80.0);
    assert_eq!(KUBERNETES_STORAGE_USAGE_THRESHOLDS.critical_percent, 90.0);
}

#[test]
fn a_root_filesystem_holds_the_images_unless_the_row_reads_an_image_disk_of_its_own() {
    assert!(!has_kubernetes_separate_image_fs(&node(50.0)));
    let cleared = StorageRow {
        latest_image_fs_capacity_bytes: None,
        latest_image_fs_available_bytes: None,
        ..node(50.0)
    };
    assert!(!has_kubernetes_separate_image_fs(&cleared));
    let zero = StorageRow {
        latest_image_fs_capacity_bytes: read_storage_text("0"),
        ..node(50.0)
    };
    assert!(!has_kubernetes_separate_image_fs(&zero));
    let separate = StorageRow {
        latest_image_fs_capacity_bytes: read_storage_text("1099511627776"),
        ..node(50.0)
    };
    assert!(has_kubernetes_separate_image_fs(&separate));

    assert_eq!(
        kubernetes_node_root_disk_thresholds(&node(50.0)),
        KUBERNETES_IMAGE_DISK_USAGE_THRESHOLDS
    );
    let with_image = StorageRow {
        latest_image_fs_capacity_bytes: Some(100.0 * GIB),
        ..node(50.0)
    };
    assert_eq!(
        kubernetes_node_root_disk_thresholds(&with_image),
        KUBERNETES_STORAGE_USAGE_THRESHOLDS
    );
}

#[test]
fn a_root_filesystem_reads_its_level_holding_the_images_and_holding_none() {
    use StorageUsageLevel::{Critical, Normal, Warning};
    for (used, holding_images, holding_none) in [
        (79.0, Normal, Normal),
        (80.0, Warning, Warning),
        (84.0, Warning, Warning),
        (85.0, Critical, Warning),
        (89.0, Critical, Warning),
        (90.0, Critical, Critical),
    ] {
        assert_eq!(
            kubernetes_node_root_disk_usage(&node(used)).map(|usage| usage.level),
            Some(holding_images),
            "{used}"
        );
        let row = StorageRow {
            latest_image_fs_capacity_bytes: Some(100.0 * GIB),
            latest_image_fs_available_bytes: Some(50.0 * GIB),
            ..node(used)
        };
        assert_eq!(
            kubernetes_node_root_disk_usage(&row).map(|usage| usage.level),
            Some(holding_none),
            "{used}"
        );
    }
}

#[test]
fn a_claim_is_still_almost_out_of_space_at_90_never_at_85() {
    let row = StorageRow {
        latest_volume_capacity_bytes: Some(100.0 * GIB),
        latest_volume_available_bytes: Some(15.0 * GIB),
        ..StorageRow::default()
    };
    assert_eq!(
        kubernetes_volume_usage(&row).map(|usage| usage.level),
        Some(StorageUsageLevel::Warning)
    );
}

// --- whether a node's images have a disk of their own ---

const TB: f64 = 1024.0 * GIB;

#[test]
fn one_scrape_reads_the_same_filesystem_the_same() {
    // As a KinD node's kubelet reported its root and image filesystems.
    assert_eq!(
        is_separate_kubernetes_image_fs(
            Some(2_129_040_207_872.0),
            Some(308_024_541_184.0),
            Some(2_129_040_207_872.0),
            Some(308_024_541_184.0),
        ),
        Some(false)
    );
}

#[test]
fn a_different_size_is_a_disk_of_its_own() {
    assert_eq!(
        is_separate_kubernetes_image_fs(
            Some(100.0 * GIB),
            Some(50.0 * GIB),
            Some(TB),
            Some(50.0 * GIB)
        ),
        Some(true)
    );
}

#[test]
fn the_same_size_but_other_room_left_past_a_sliver_is_a_disk_of_its_own() {
    assert_eq!(KUBERNETES_IMAGE_FS_DIFFERENCE_SHARE, 0.01);
    assert_eq!(
        is_separate_kubernetes_image_fs(
            Some(100.0 * GIB),
            Some(50.0 * GIB),
            Some(100.0 * GIB),
            Some(48.0 * GIB)
        ),
        Some(true)
    );
    assert_eq!(
        is_separate_kubernetes_image_fs(
            Some(100.0 * GIB),
            Some(50.0 * GIB),
            Some(100.0 * GIB),
            Some(49.5 * GIB)
        ),
        Some(false)
    );
}

#[test]
fn a_reading_missing_says_nothing() {
    assert_eq!(
        is_separate_kubernetes_image_fs(
            Some(100.0 * GIB),
            None,
            Some(100.0 * GIB),
            Some(50.0 * GIB)
        ),
        None
    );
    assert_eq!(
        is_separate_kubernetes_image_fs(Some(0.0), Some(0.0), Some(100.0 * GIB), Some(50.0 * GIB)),
        None
    );
}
