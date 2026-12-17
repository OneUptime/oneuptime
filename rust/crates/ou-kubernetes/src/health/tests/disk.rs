//! Node's `KubernetesDiskHealth.test.ts`: a nearly full claim and a node nearly out of
//! disk under the cluster's Needs attention (#9643, #9645). The disk comes from the
//! metrics, the rest of a row from the snapshot: the rules read both, so the claims
//! list's amber bar, the claim's status, the stored verdict and Needs attention say
//! the same thing, at the same lines.

use super::*;
use crate::js_builtins::math_round;

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

/// This suite's `SEEN`, 2026-11-19T12:00:00.000Z.
fn disk_seen() -> DateTime<Utc> {
    DateTime::from_timestamp_millis(1_795_089_600_000).unwrap_or_default()
}

fn disk_ago(minutes: i64) -> DateTime<Utc> {
    disk_seen() - Duration::minutes(minutes)
}

/// `textsOf(assessment)`: the templates of its reasons.
fn texts_of(reasons: &[HealthText]) -> Vec<&str> {
    reasons.iter().map(|reason| reason.text.as_str()).collect()
}

/// `Math.round(capacity * (1 - usedPercent / 100))`: what is left.
fn bytes_left(capacity: f64, used_percent: f64) -> f64 {
    math_round(capacity * (1.0 - used_percent / 100.0))
}

/// `claim({...})`: data-postgres-0 of the db namespace, bound, a day old, 100 GiB half
/// used by a reading a minute old.
fn claim() -> ClaimRow {
    ClaimRow {
        name: "data-postgres-0".to_string(),
        namespace: "db".to_string(),
        phase: "Bound".to_string(),
        used_percent: Some(50.0),
        capacity_gib: 100.0,
        measured_minutes_ago: 1,
        inodes: None,
        inodes_free: None,
        owner_references: None,
    }
}

#[derive(Debug, Clone)]
struct ClaimRow {
    name: String,
    namespace: String,
    phase: String,
    used_percent: Option<f64>,
    capacity_gib: f64,
    measured_minutes_ago: i64,
    inodes: Option<f64>,
    inodes_free: Option<f64>,
    owner_references: Option<Value>,
}

impl ClaimRow {
    fn name(self, name: &str) -> Self {
        Self {
            name: name.to_string(),
            ..self
        }
    }

    fn namespace(self, namespace: &str) -> Self {
        Self {
            namespace: namespace.to_string(),
            ..self
        }
    }

    fn phase(self, phase: &str) -> Self {
        Self {
            phase: phase.to_string(),
            ..self
        }
    }

    fn used_percent(self, used_percent: f64) -> Self {
        Self {
            used_percent: Some(used_percent),
            ..self
        }
    }

    fn capacity_gib(self, capacity_gib: f64) -> Self {
        Self {
            capacity_gib,
            ..self
        }
    }

    fn measured_minutes_ago(self, measured_minutes_ago: i64) -> Self {
        Self {
            measured_minutes_ago,
            ..self
        }
    }

    fn owners(self, owner_references: Value) -> Self {
        Self {
            owner_references: Some(owner_references),
            ..self
        }
    }

    fn row(self) -> HealthRow {
        let capacity = self.capacity_gib * GIB;
        HealthRow {
            kind: Some("PersistentVolumeClaim".to_string()),
            namespace_key: Some(self.namespace),
            name: Some(self.name),
            phase: Some(self.phase.clone()),
            owner_references: self.owner_references,
            spec: Some(json!({ "volumeMode": "Filesystem" })),
            status: Some(json!({ "phase": self.phase })),
            last_seen_at: Some(disk_seen()),
            resource_creation_timestamp: Some(disk_ago(60 * 24)),
            storage: StorageRow {
                latest_volume_capacity_bytes: self.used_percent.map(|_| capacity),
                latest_volume_available_bytes: self
                    .used_percent
                    .map(|used| bytes_left(capacity, used)),
                latest_volume_inodes: self.inodes,
                latest_volume_inodes_free: self.inodes_free,
                latest_volume_measured_at: Some(disk_ago(self.measured_minutes_ago)),
                ..StorageRow::default()
            },
            ..HealthRow::default()
        }
    }
}

/// `node({...})`: node-1 with a 100 GiB root disk, 40% used. Without an image disk
/// it keeps its container images on the root disk, as most nodes do, so that disk is
/// nearly full from 80% and almost full from 85%, where the kubelet starts evicting
/// pods (#10057). With one, the images have a 400 GiB disk of their own, and the root
/// disk is almost full at 90%.
fn disk_node() -> DiskNode {
    DiskNode {
        name: "node-1".to_string(),
        is_ready: true,
        disk_pressure: false,
        unschedulable: false,
        used_percent: Some(40.0),
        image_used_percent: None,
        measured_minutes_ago: 1,
    }
}

#[derive(Debug, Clone)]
struct DiskNode {
    name: String,
    is_ready: bool,
    disk_pressure: bool,
    unschedulable: bool,
    used_percent: Option<f64>,
    image_used_percent: Option<f64>,
    measured_minutes_ago: i64,
}

impl DiskNode {
    fn name(self, name: &str) -> Self {
        Self {
            name: name.to_string(),
            ..self
        }
    }

    fn not_ready(self) -> Self {
        Self {
            is_ready: false,
            ..self
        }
    }

    fn disk_pressure(self) -> Self {
        Self {
            disk_pressure: true,
            ..self
        }
    }

    fn unschedulable(self) -> Self {
        Self {
            unschedulable: true,
            ..self
        }
    }

    /// `usedPercent`, `None` for a row with no reading.
    fn used_percent(self, used_percent: Option<f64>) -> Self {
        Self {
            used_percent,
            ..self
        }
    }

    fn image_used_percent(self, image_used_percent: f64) -> Self {
        Self {
            image_used_percent: Some(image_used_percent),
            ..self
        }
    }

    fn measured_minutes_ago(self, measured_minutes_ago: i64) -> Self {
        Self {
            measured_minutes_ago,
            ..self
        }
    }

    fn row(self) -> HealthRow {
        let mut node_conditions = vec![json!({
            "type": "Ready",
            "status": if self.is_ready { "True" } else { "False" },
            "message": if self.is_ready { "" } else { "kubelet stopped posting" },
            "lastTransitionTime": iso(disk_ago(30)),
        })];
        if self.disk_pressure {
            node_conditions.push(json!({
                "type": "DiskPressure",
                "status": "True",
                "message": "kubelet has disk pressure",
                "lastTransitionTime": iso(disk_ago(20)),
            }));
        }
        let root = 100.0 * GIB;
        let image = 400.0 * GIB;
        HealthRow {
            kind: Some("Node".to_string()),
            namespace_key: Some(String::new()),
            name: Some(self.name),
            is_ready: Some(self.is_ready),
            has_memory_pressure: Some(false),
            has_disk_pressure: Some(self.disk_pressure),
            has_pid_pressure: Some(false),
            spec: Some(json!({ "unschedulable": self.unschedulable })),
            status: Some(json!({ "conditions": node_conditions })),
            last_seen_at: Some(disk_seen()),
            resource_creation_timestamp: Some(disk_ago(60 * 24 * 30)),
            storage: StorageRow {
                latest_volume_capacity_bytes: self.used_percent.map(|_| root),
                latest_volume_available_bytes: self.used_percent.map(|used| bytes_left(root, used)),
                latest_image_fs_capacity_bytes: self.image_used_percent.map(|_| image),
                latest_image_fs_available_bytes: self
                    .image_used_percent
                    .map(|used| bytes_left(image, used)),
                latest_volume_measured_at: Some(disk_ago(self.measured_minutes_ago)),
                ..StorageRow::default()
            },
            ..HealthRow::default()
        }
    }
}

// --- a claim's status says its disk ---

#[test]
fn a_bound_claim_with_room_is_bound_as_before() {
    let assessment = assess_volume_claim(&claim().used_percent(60.0).row(), disk_seen());
    assert_eq!(assessment.severity, None);
    assert_eq!(assessment.status.text, "Bound");
    assert_eq!(assessment.tone, Tone::Positive);
}

#[test]
fn a_claim_80_percent_used_is_nearly_full_a_warning_with_how_much_is_used_and_free() {
    let assessment = assess_volume_claim(&claim().used_percent(85.0).row(), disk_seen());
    assert_eq!(assessment.severity, Some(Severity::Warning));
    assert_eq!(assessment.status.text, "Nearly full");
    assert_eq!(assessment.tone, Tone::Warning);
    assert_eq!(
        to_json(&assessment.reasons),
        json!([{
            "text": "{{percent}} used, {{free}} free",
            "values": { "percent": "85%", "free": "15\u{a0}GiB" },
        }])
    );
}

#[test]
fn a_claim_90_percent_used_is_almost_out_of_space_critical() {
    let assessment = assess_volume_claim(
        &claim().used_percent(97.0).capacity_gib(10.0).row(),
        disk_seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Critical));
    assert_eq!(assessment.status.text, "Almost out of space");
    assert_eq!(assessment.tone, Tone::Danger);
}

#[test]
fn a_reading_older_than_fifteen_minutes_says_nothing_no_pod_mounts_it_now() {
    let assessment = assess_volume_claim(
        &claim().used_percent(99.0).measured_minutes_ago(16).row(),
        disk_seen(),
    );
    assert_eq!(assessment.severity, None);
    assert_eq!(assessment.status.text, "Bound");
}

#[test]
fn a_reading_taken_after_the_snapshot_is_fresh_the_metrics_run_ahead_of_it() {
    let assessment = assess_volume_claim(
        &claim().used_percent(91.0).measured_minutes_ago(-4).row(),
        disk_seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Critical));
}

#[test]
fn a_lost_claim_stays_lost_a_pending_one_pending_only_a_bound_one_is_measured() {
    let lost = assess_volume_claim(&claim().phase("Lost").used_percent(95.0).row(), disk_seen());
    assert_eq!(lost.status.text, "Lost");
    assert_eq!(texts_of(&lost.reasons), ["Lost its volume"]);
    let pending = assess_volume_claim(
        &claim().phase("Pending").used_percent(95.0).row(),
        disk_seen(),
    );
    assert_eq!(pending.status.text, "Pending");
}

#[test]
fn a_row_read_without_its_disk_columns_gets_the_snapshots_verdict_alone() {
    let mut row = claim().used_percent(95.0).row();
    row.storage.latest_volume_capacity_bytes = None;
    row.storage.latest_volume_available_bytes = None;
    assert_eq!(assess_volume_claim(&row, disk_seen()).status.text, "Bound");
}

#[test]
fn the_stored_verdict_of_a_claim_is_the_same_one() {
    assert_eq!(
        health_severity(&claim().used_percent(82.0).row(), disk_seen()),
        Some(Severity::Warning)
    );
    assert_eq!(
        health_severity(&claim().used_percent(92.0).row(), disk_seen()),
        Some(Severity::Critical)
    );
    assert_eq!(
        health_severity(&claim().used_percent(50.0).row(), disk_seen()),
        None
    );
}

// --- a node's status says its disk ---

#[test]
fn a_ready_node_with_room_is_ready() {
    let assessment = assess_node(&disk_node().used_percent(Some(50.0)).row(), disk_seen());
    assert_eq!(assessment.status.text, "Ready");
}

#[test]
fn a_ready_node_almost_out_of_disk_reads_disk_almost_full_critical() {
    let assessment = assess_node(&disk_node().used_percent(Some(93.0)).row(), disk_seen());
    assert_eq!(assessment.severity, Some(Severity::Critical));
    assert_eq!(assessment.status.text, "Disk almost full");
    assert_eq!(assessment.tone, Tone::Danger);
    assert_eq!(
        to_json(&assessment.reasons),
        json!([{
            "text": "Disk {{percent}} used, {{free}} free",
            "values": { "percent": "93%", "free": "7\u{a0}GiB" },
        }])
    );
}

#[test]
fn a_node_not_ready_still_reads_not_ready_its_full_disk_among_why() {
    let assessment = assess_node(
        &disk_node().not_ready().used_percent(Some(93.0)).row(),
        disk_seen(),
    );
    assert_eq!(assessment.status.text, "Not ready");
    assert_eq!(
        texts_of(&assessment.reasons),
        ["Not ready", "Disk {{percent}} used, {{free}} free"]
    );
    assert_eq!(
        assessment.message.as_deref(),
        Some("kubelet stopped posting")
    );
}

#[test]
fn disk_pressure_and_a_nearly_full_disk_read_disk_pressure_with_how_full_it_is() {
    let assessment = assess_node(
        &disk_node().disk_pressure().used_percent(Some(82.0)).row(),
        disk_seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Warning));
    assert_eq!(assessment.status.text, "Disk pressure");
    assert_eq!(
        texts_of(&assessment.reasons),
        ["Disk pressure", "Disk {{percent}} used, {{free}} free"]
    );
    assert_eq!(
        assessment
            .reasons
            .get(1)
            .map(|reason| to_json(&reason.values)),
        Some(json!({ "percent": "82%", "free": "18\u{a0}GiB" }))
    );
}

// 86% of a disk that holds the node's images is past the kubelet's 85%: it is
// evicting pods there, so the disk is almost full, not nearly (#10057). Before, every
// node disk was almost full only from 90%.
#[test]
fn disk_pressure_at_86_percent_of_the_disk_that_holds_the_images_is_almost_full_so_the_disk_leads()
{
    let assessment = assess_node(
        &disk_node().disk_pressure().used_percent(Some(86.0)).row(),
        disk_seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Critical));
    assert_eq!(assessment.status.text, "Disk almost full");
    assert_eq!(assessment.tone, Tone::Danger);
    assert_eq!(
        to_json(&assessment.reasons),
        json!([
            {
                "text": "Disk {{percent}} used, {{free}} free",
                "values": { "percent": "86%", "free": "14\u{a0}GiB" },
            },
            { "text": "Disk pressure" },
        ])
    );
}

#[test]
fn disk_pressure_at_86_percent_of_a_root_disk_whose_images_have_a_disk_of_their_own_is_still_nearly_full(
) {
    let assessment = assess_node(
        &disk_node()
            .disk_pressure()
            .used_percent(Some(86.0))
            .image_used_percent(30.0)
            .row(),
        disk_seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Warning));
    assert_eq!(assessment.status.text, "Disk pressure");
    assert_eq!(
        texts_of(&assessment.reasons),
        ["Disk pressure", "Disk {{percent}} used, {{free}} free"]
    );
}

#[test]
fn the_disk_that_holds_the_images_is_nearly_full_up_to_85_percent_and_almost_full_from_it() {
    let status = |row: HealthRow| assess_node(&row, disk_seen()).status.text;
    assert_eq!(
        status(disk_node().used_percent(Some(84.0)).row()),
        "Disk nearly full"
    );
    assert_eq!(
        status(disk_node().used_percent(Some(85.0)).row()),
        "Disk almost full"
    );
    // A root disk that holds no images is almost full only at 90%.
    assert_eq!(
        status(
            disk_node()
                .used_percent(Some(89.0))
                .image_used_percent(30.0)
                .row()
        ),
        "Disk nearly full"
    );
    assert_eq!(
        status(
            disk_node()
                .used_percent(Some(90.0))
                .image_used_percent(30.0)
                .row()
        ),
        "Disk almost full"
    );
}

#[test]
fn disk_pressure_and_an_almost_full_disk_the_disk_leads_and_pressure_is_still_said() {
    let assessment = assess_node(
        &disk_node().disk_pressure().used_percent(Some(95.0)).row(),
        disk_seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Critical));
    assert_eq!(assessment.status.text, "Disk almost full");
    assert_eq!(
        texts_of(&assessment.reasons),
        ["Disk {{percent}} used, {{free}} free", "Disk pressure"]
    );
    // Kubernetes' own message stays the condition's.
    assert_eq!(
        assessment.message.as_deref(),
        Some("kubelet has disk pressure")
    );
}

#[test]
fn a_cordoned_node_nearly_out_of_disk_needs_a_look_all_the_same() {
    let assessment = assess_node(
        &disk_node().unschedulable().used_percent(Some(84.0)).row(),
        disk_seen(),
    );
    assert_eq!(assessment.status.text, "Disk nearly full");
    assert_eq!(assessment.severity, Some(Severity::Warning));
}

#[test]
fn its_image_disk_of_its_own_counts_too() {
    let assessment = assess_node(
        &disk_node()
            .used_percent(Some(30.0))
            .image_used_percent(88.0)
            .row(),
        disk_seen(),
    );
    assert_eq!(
        texts_of(&assessment.reasons),
        ["Image disk {{percent}} used, {{free}} free"]
    );
}

#[test]
fn a_stale_reading_or_none_leaves_the_node_as_its_conditions_say() {
    let stale = assess_node(
        &disk_node()
            .used_percent(Some(95.0))
            .measured_minutes_ago(20)
            .row(),
        disk_seen(),
    );
    assert_eq!(stale.status.text, "Ready");
    let none = assess_node(&disk_node().used_percent(None).row(), disk_seen());
    assert_eq!(none.status.text, "Ready");
}

#[test]
fn the_dispatcher_hands_the_node_its_clock_the_snapshots_time() {
    let row = disk_node().used_percent(Some(92.0)).row();
    assert_eq!(
        assess_resource(&row, disk_seen()).severity,
        Some(Severity::Critical)
    );
    assert_eq!(
        assess_resource(&row, DateTime::from_timestamp_millis(0).unwrap_or_default()).severity,
        Some(Severity::Critical)
    );
}

// --- the cluster's Needs attention lists a full claim and a full node ---

#[test]
fn each_is_a_finding_of_its_own_with_why_the_most_urgent_first() -> Result<(), String> {
    let findings = attention_findings(
        &[
            claim()
                .name("data-kafka-0")
                .namespace("queue")
                .used_percent(82.0)
                .row(),
            claim().name("data-postgres-0").used_percent(96.0).row(),
            claim().name("cache").used_percent(10.0).row(),
            disk_node().name("node-2").used_percent(Some(91.0)).row(),
        ],
        disk_seen(),
        true,
    );
    let summary: Vec<String> = findings
        .iter()
        .map(|finding| format!("{} {}", finding.severity.as_str(), finding.key))
        .collect();
    assert_eq!(
        summary,
        [
            "critical Node:node-2",
            "critical PersistentVolumeClaim:db/data-postgres-0",
            "warning PersistentVolumeClaim:queue/data-kafka-0",
        ]
    );
    let postgres = findings.get(1).ok_or("the postgres claim's finding")?;
    assert_eq!(
        to_json(&postgres.reasons),
        json!([{
            "text": "{{percent}} used, {{free}} free",
            "values": { "percent": "96%", "free": "4\u{a0}GiB" },
        }])
    );
    Ok(())
}

#[test]
fn a_claim_nearly_full_makes_the_cluster_degraded_almost_full_unhealthy() {
    let health = |used_percent: f64| {
        let findings = attention_findings(
            &[claim().used_percent(used_percent).row()],
            disk_seen(),
            true,
        );
        cluster_health(findings.iter().map(|finding| finding.severity))
    };
    assert_eq!(health(85.0), ClusterHealth::Degraded);
    assert_eq!(health(95.0), ClusterHealth::Unhealthy);
}

#[test]
fn a_generic_ephemeral_volumes_claim_is_listed_as_any_other_claim() {
    let findings = attention_findings(
        &[claim()
            .name("web-0-scratch")
            .used_percent(92.0)
            .owners(json!({ "items": [{ "kind": "Pod", "name": "web-0", "uid": "pod-uid" }] }))
            .row()],
        disk_seen(),
        true,
    );
    let keys: Vec<&str> = findings
        .iter()
        .map(|finding| finding.key.as_str())
        .collect();
    assert_eq!(keys, ["PersistentVolumeClaim:db/web-0-scratch"]);
}
