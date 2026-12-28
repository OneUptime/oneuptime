//! What a Proxmox VE cluster holds (`ProxmoxResource`): its nodes, guests and storages,
//! read from the Prometheus PVE exporter's series - and from the same series made of
//! Proxmox VE's own push ([`super::proxmox_native`]) - as Node's ingest read them
//! (`bufferProxmoxSnapshotMetric`, `flushProxmoxSnapshotBuffers` and
//! `ProxmoxResourceService`'s `bulkUpsert`, `bulkUpdateLatestMetrics`,
//! `bulkUpdateStartOnBoot` and `recordGuestPowerTasks`), and what the snapshot says of the
//! cluster itself (`deriveProxmoxClusterSnapshotExtras`). How many of them the cluster holds is
//! counted from the rows ([`PROXMOX_CLUSTER_COUNTS`]).

use super::container_host::{parse_id, InventoryWriteError};
use super::counts::{self, PROXMOX_CLUSTER_COUNTS};
use super::heartbeat::{self, Extras, MetadataValue, PROXMOX_CLUSTER};
use super::js::js_parse_int;
use super::proxmox_native::{self, SilentNodeReport};
use super::snapshot::{int4, int8, keep_first, keep_newest, numeric, Reading};
use super::snapshot_throttle::{compute_fingerprint, FingerprintPart, SnapshotThrottle};
use super::{long_text, short_text, UPSERT_BATCH_SIZE};
use chrono::{DateTime, Utc};
use ou_kubernetes::js_builtins::math_round;
use sqlx::{PgPool, Postgres, QueryBuilder};
use std::collections::{BTreeMap, BTreeSet};

/// `PROXMOX_GUEST_POWER_TASK_METRIC_NAME`: the last power task the Proxmox AI agent read
/// of a guest from the task log (#10017).
pub const GUEST_POWER_TASK_METRIC: &str = "pve_guest_last_power_task";

/// `PVE_NODE_CONFIG_METRIC_NAME`: read from a guest's configuration, by a collector of its
/// own: it says nothing of whether the guest is there now.
const NODE_CONFIG_METRIC: &str = "pve_onboot_status";

/// `PVE_SNAPSHOT_METRIC_NAMES`.
pub fn is_snapshot_metric(name: &str) -> bool {
    matches!(
        name,
        "pve_up"
            | "pve_node_info"
            | "pve_guest_info"
            | "pve_storage_info"
            | "pve_version_info"
            | "pve_ha_state"
            | NODE_CONFIG_METRIC
            | "pve_lock_state"
            | "pve_storage_shared"
            | "pve_uptime_seconds"
            | "pve_cpu_usage_ratio"
            | "pve_cpu_usage_limit"
            | "pve_memory_usage_bytes"
            | "pve_memory_size_bytes"
            | "pve_disk_usage_bytes"
            | "pve_disk_size_bytes"
            | "pve_not_backed_up_total"
            | "pve_not_backed_up_info"
            | GUEST_POWER_TASK_METRIC
    )
}

/// One node, guest or storage as a request's readings say it
/// (`ProxmoxResourceBufferEntry`).
#[derive(Debug, Clone, PartialEq)]
pub struct ProxmoxEntry {
    /// `Node`, `Guest` or `Storage`.
    pub kind: &'static str,
    /// Proxmox VE's id (`node/pve1`, `qemu/100`, `storage/pve1/local`).
    pub external_id: String,
    /// `name`.
    pub name: Option<String>,
    /// `vmid`.
    pub vmid: Option<f64>,
    /// `guestType`: `qemu` or `lxc`.
    pub guest_type: Option<String>,
    /// `parentNodeName`.
    pub parent_node_name: Option<String>,
    /// `isUp`.
    pub is_up: Option<bool>,
    /// `haState`.
    pub ha_state: Option<String>,
    /// `onboot`.
    pub onboot: Option<bool>,
    /// `uptimeSeconds`.
    pub uptime_seconds: Option<f64>,
    /// `latestCpuPercent`.
    pub cpu_percent: Option<f64>,
    /// `latestMemoryBytes`.
    pub memory_bytes: Option<f64>,
    /// `maxMemoryBytes`.
    pub max_memory_bytes: Option<f64>,
    /// `latestDiskBytes`.
    pub disk_bytes: Option<f64>,
    /// `maxDiskBytes`.
    pub max_disk_bytes: Option<f64>,
    /// `isTemplate`.
    pub is_template: Option<bool>,
    /// `tags`; empty for none.
    pub tags: Option<String>,
    /// `lockState` and when it was read; empty for no lock.
    pub lock: Option<(String, DateTime<Utc>)>,
    /// `cpuCount`.
    pub cpu_count: Option<f64>,
    /// `storageType`.
    pub storage_type: Option<String>,
    /// `storageContent`.
    pub storage_content: Option<String>,
    /// `isShared`.
    pub is_shared: Option<bool>,
    /// `subscriptionLevel`; empty for none.
    pub subscription_level: Option<String>,
    /// Whether a reading of the resource itself was among them, and not only one of its
    /// configuration.
    pub reports_status: bool,
    /// The latest of its readings.
    pub observed_at: DateTime<Utc>,
}

impl ProxmoxEntry {
    fn empty(kind: &'static str, external_id: &str, reading: &Reading<'_>) -> Self {
        Self {
            kind,
            external_id: external_id.to_string(),
            name: None,
            vmid: None,
            guest_type: None,
            parent_node_name: None,
            is_up: None,
            ha_state: None,
            onboot: None,
            uptime_seconds: None,
            cpu_percent: None,
            memory_bytes: None,
            max_memory_bytes: None,
            disk_bytes: None,
            max_disk_bytes: None,
            is_template: None,
            tags: None,
            lock: None,
            cpu_count: None,
            storage_type: None,
            storage_content: None,
            is_shared: None,
            subscription_level: None,
            reports_status: reading.metric != NODE_CONFIG_METRIC,
            observed_at: reading.observed_at,
        }
    }

    /// What the reading's metric says of its resource; whether it says anything.
    fn read(&mut self, reading: &Reading<'_>) -> bool {
        let text = |key: &str| reading.label(key).map(str::to_string);
        let text_or_empty = |key: &str| reading.label_or_empty(key).map(str::to_string);
        match reading.metric {
            "pve_up" => self.is_up = Some(reading.is_on()),
            "pve_node_info" => {
                self.name = text("name");
                self.subscription_level = text_or_empty("level");
            }
            "pve_guest_info" => {
                self.name = text("name");
                self.is_template = match reading.label_or_empty("template") {
                    Some("1" | "true") => Some(true),
                    Some("0" | "false") => Some(false),
                    _ => None,
                };
                self.tags = text_or_empty("tags");
            }
            "pve_storage_info" => {
                self.name = text("storage");
                self.storage_type = text("plugintype");
                self.storage_content = text_or_empty("content");
            }
            "pve_storage_shared" if self.kind == "Storage" => {
                self.is_shared = Some(reading.is_on());
            }
            "pve_lock_state" if self.kind == "Guest" => {
                let state = if reading.is_on() {
                    text("state").unwrap_or_default()
                } else {
                    String::new()
                };
                self.lock = Some((state, reading.observed_at));
            }
            "pve_cpu_usage_limit" => {
                self.cpu_count = Some(math_round(reading.value).max(0.0));
            }
            // The exporter sends one series a state, 1 for the one that holds.
            "pve_ha_state" if reading.is_on() => self.ha_state = text("state"),
            NODE_CONFIG_METRIC => self.onboot = Some(reading.is_on()),
            "pve_uptime_seconds" => self.uptime_seconds = Some(reading.whole()),
            "pve_cpu_usage_ratio" => self.cpu_percent = Some(reading.value * 100.0),
            "pve_memory_usage_bytes" => self.memory_bytes = Some(reading.whole()),
            "pve_memory_size_bytes" => self.max_memory_bytes = Some(reading.whole()),
            "pve_disk_usage_bytes" => self.disk_bytes = Some(reading.whole()),
            "pve_disk_size_bytes" => self.max_disk_bytes = Some(reading.whole()),
            _ => return false,
        }
        true
    }

    fn memory_percent(&self) -> Option<f64> {
        match (self.memory_bytes, self.max_memory_bytes) {
            (Some(used), Some(max)) if max > 0.0 => Some((used / max) * 100.0),
            _ => None,
        }
    }
}

/// The last power task the AI agent read of a guest (`ProxmoxGuestPowerTaskReading`).
#[derive(Debug, Clone, PartialEq)]
pub struct GuestPowerTask {
    /// `type`: `qmstop`, `vzstart`...; none when the guest's last task is not known.
    pub task_type: Option<String>,
    /// `user`.
    pub user: Option<String>,
    /// `status`.
    pub status: Option<String>,
    /// `at`: when it ended.
    pub at: Option<DateTime<Utc>>,
    /// `readAt`.
    pub read_at: DateTime<Utc>,
}

/// What a request says of one Proxmox cluster (`ProxmoxClusterSnapshotBufferEntry`, with
/// its resources).
#[derive(Debug, Clone, Default)]
pub struct ProxmoxSnapshot {
    /// By `<kind>|<externalId>`.
    entries: BTreeMap<String, ProxmoxEntry>,
    pve_version: Option<String>,
    saw_backup_info: bool,
    guests_without_backup_count: Option<f64>,
    not_backed_up_ids: BTreeSet<String>,
    /// Each node pushes itself (Proxmox VE's own push), so a batch is one node's.
    is_native_push: bool,
    quorate: Option<(bool, DateTime<Utc>)>,
    guest_power_tasks: BTreeMap<String, GuestPowerTask>,
}

impl ProxmoxSnapshot {
    /// `bufferProxmoxSnapshotMetric`: one reading of the cluster's snapshot.
    /// `native_push` says the request is Proxmox VE's own push.
    pub fn observe(&mut self, reading: &Reading<'_>, native_push: bool) {
        self.is_native_push |= native_push;
        match reading.metric {
            "pve_version_info" => {
                if let Some(version) = reading.label("version") {
                    self.pve_version = Some(version.to_string());
                }
                return;
            }
            "pve_not_backed_up_total" => {
                self.saw_backup_info = true;
                self.guests_without_backup_count = Some(reading.whole());
                return;
            }
            "pve_not_backed_up_info" => {
                self.saw_backup_info = true;
                if let Some(id) = reading.label("id") {
                    self.not_backed_up_ids.insert(id.to_string());
                }
                return;
            }
            _ => {}
        }
        let Some(id) = reading.label("id") else {
            return;
        };
        if reading.metric == GUEST_POWER_TASK_METRIC {
            self.observe_power_task(id, reading);
            return;
        }
        let (id_prefix, id_suffix) = match id.split_once('/') {
            Some((prefix, suffix)) if !prefix.is_empty() => (prefix, Some(suffix)),
            _ => ("", None),
        };
        let pve_type = reading.label("pve.type").unwrap_or(id_prefix);
        let scope = reading.label("pve.scope").unwrap_or(match id_prefix {
            "qemu" | "lxc" => "guest",
            prefix => prefix,
        });
        if scope == "cluster" && reading.metric == "pve_up" {
            if self
                .quorate
                .is_none_or(|(_, observed_at)| reading.observed_at >= observed_at)
            {
                self.quorate = Some((reading.is_on(), reading.observed_at));
            }
            return;
        }
        let kind = match scope {
            "node" => "Node",
            "guest" => "Guest",
            "storage" => "Storage",
            _ => return,
        };
        let mut entry = ProxmoxEntry::empty(kind, id, reading);
        if kind == "Guest" {
            entry.guest_type = matches!(pve_type, "qemu" | "lxc").then(|| pve_type.to_string());
            entry.vmid = id_suffix.and_then(js_parse_int);
        }
        if kind != "Node" {
            entry.parent_node_name = reading.label("node").map(str::to_string);
        }
        if entry.read(reading) {
            self.fold(entry);
        }
    }

    /// `bufferProxmoxGuestPowerTask`.
    fn observe_power_task(&mut self, id: &str, reading: &Reading<'_>) {
        let is_guest = id
            .strip_prefix("qemu/")
            .or_else(|| id.strip_prefix("lxc/"))
            .is_some_and(|vmid| !vmid.is_empty() && vmid.bytes().all(|b| b.is_ascii_digit()));
        if !is_guest
            || self
                .guest_power_tasks
                .get(id)
                .is_some_and(|existing| existing.read_at > reading.observed_at)
        {
            return;
        }
        let task_type = reading.label("pve.task.type");
        #[allow(clippy::cast_possible_truncation)]
        let at = (reading.value > 0.0)
            .then(|| DateTime::<Utc>::from_timestamp_millis((reading.value * 1000.0) as i64))
            .flatten()
            .filter(|_| task_type.is_some());
        let text = |key: &str| at.and_then(|_| reading.label(key)).map(str::to_string);
        self.guest_power_tasks.insert(
            id.to_string(),
            GuestPowerTask {
                task_type: text("pve.task.type"),
                user: text("pve.task.user"),
                status: text("pve.task.status"),
                at,
                read_at: reading.observed_at,
            },
        );
    }

    /// `foldProxmoxResourceSnapshot`.
    fn fold(&mut self, patch: ProxmoxEntry) {
        let key = format!("{}|{}", patch.kind, patch.external_id);
        let Some(existing) = self.entries.get_mut(&key) else {
            self.entries.insert(key, patch);
            return;
        };
        let newer = patch.observed_at >= existing.observed_at;
        keep_first!(existing, patch, name, vmid, guest_type, parent_node_name);
        keep_newest!(
            existing,
            patch,
            newer,
            is_up,
            ha_state,
            onboot,
            uptime_seconds,
            cpu_percent,
            memory_bytes,
            max_memory_bytes,
            disk_bytes,
            max_disk_bytes,
            is_template,
            tags,
            cpu_count,
            storage_type,
            storage_content,
            is_shared,
            subscription_level,
        );
        // Of one scrape's lock series, the one that holds is the guest's lock: the others
        // say only that theirs does not.
        if let Some((state, read_at)) = &patch.lock {
            let takes = match &existing.lock {
                None => true,
                Some((_, existing_at)) => {
                    read_at > existing_at || (read_at == existing_at && !state.is_empty())
                }
            };
            if takes {
                existing.lock = Some((state.clone(), *read_at));
            }
        }
        existing.reports_status |= patch.reports_status;
        existing.observed_at = existing.observed_at.max(patch.observed_at);
    }

    /// `computeProxmoxGuestBackedUp`: whether a backup job covers a guest; none when the
    /// batch did not say which guests none covers.
    fn is_backed_up(&self, entry: &ProxmoxEntry) -> Option<bool> {
        if entry.kind != "Guest" || !self.saw_backup_info {
            return None;
        }
        let names = |id: &str| self.not_backed_up_ids.contains(id);
        let vmid = entry.vmid.map(super::js::js_number_to_string);
        Some(!names(&entry.external_id) && !vmid.as_deref().is_some_and(names))
    }

    /// Whether the request carried what Proxmox VE's API says of the cluster: that is when the
    /// cluster counts as seen (#7439). A guest's configuration and its last power task are read by
    /// collectors of their own.
    fn was_read(&self) -> bool {
        self.entries.values().any(|entry| entry.reports_status)
            || self.extras().iter().any(|(_, value)| value.is_some())
    }

    /// `deriveProxmoxClusterSnapshotExtras`: what the batch says of the cluster itself.
    fn extras(&self) -> Extras {
        vec![
            (
                "pveVersion",
                self.pve_version.clone().map(MetadataValue::Text),
            ),
            (
                "guestsWithoutBackupCount",
                int4(self.guests_without_backup_count).map(MetadataValue::Integer),
            ),
            (
                "isQuorate",
                self.quorate
                    .map(|(quorate, _)| MetadataValue::Flag(quorate)),
            ),
        ]
    }
}

/// What a request says of the Proxmox clusters, by cluster row id.
#[derive(Debug, Default)]
pub struct ProxmoxInventory {
    /// By cluster.
    pub clusters: BTreeMap<String, ProxmoxSnapshot>,
    /// The nodes a native push found silent, by cluster.
    pub silent_nodes: BTreeMap<String, SilentNodeReport>,
}

impl ProxmoxInventory {
    /// Whether it holds nothing to write.
    pub fn is_empty(&self) -> bool {
        self.clusters.is_empty() && self.silent_nodes.is_empty()
    }

    /// `flushProxmoxSnapshotBuffers`. Never fails: a failure is logged.
    pub async fn flush(mut self, pool: &PgPool, project_id: &str) {
        let cluster_ids: BTreeSet<String> = self
            .clusters
            .keys()
            .chain(self.silent_nodes.keys())
            .cloned()
            .collect();
        for cluster_id in cluster_ids {
            let snapshot = self.clusters.remove(&cluster_id);
            let mut has_changed = false;
            if let Some(snapshot) = &snapshot {
                has_changed = flush_resources(pool, project_id, &cluster_id, snapshot).await;
                flush_start_on_boot(pool, project_id, &cluster_id, snapshot).await;
                if let Err(err) =
                    record_power_tasks(pool, project_id, &cluster_id, &snapshot.guest_power_tasks)
                        .await
                {
                    tracing::warn!(
                        "Proxmox snapshot writeback (guest power tasks) failed for cluster {cluster_id}: {err}"
                    );
                }
            }
            if let Some(report) = self.silent_nodes.remove(&cluster_id) {
                has_changed |= proxmox_native::mark_silent_nodes_offline(
                    pool,
                    project_id,
                    &cluster_id,
                    &report,
                )
                .await;
            }
            if has_changed {
                counts::count_again(pool, &PROXMOX_CLUSTER_COUNTS, &cluster_id).await;
            }
            if let Some(snapshot) = snapshot.filter(ProxmoxSnapshot::was_read) {
                heartbeat::write_extras(pool, &PROXMOX_CLUSTER, &cluster_id, &snapshot.extras())
                    .await;
            }
        }
    }
}

/// Whether rows were written.
async fn flush_resources(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
    snapshot: &ProxmoxSnapshot,
) -> bool {
    flush_resources_with(
        pool,
        project_id,
        cluster_id,
        snapshot,
        &SnapshotThrottle::global(),
    )
    .await
}

async fn flush_resources_with(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
    snapshot: &ProxmoxSnapshot,
    throttle: &SnapshotThrottle,
) -> bool {
    let entries: Vec<ProxmoxEntry> = snapshot
        .entries
        .values()
        .filter(|entry| entry.reports_status)
        .cloned()
        .collect();
    let selection = throttle
        .filter_due(
            "proxmox-resource",
            entries,
            |entry: &ProxmoxEntry| format!("{cluster_id}:{}:{}", entry.kind, entry.external_id),
            |entry: &ProxmoxEntry| {
                compute_fingerprint(&[
                    entry.name.as_deref().into(),
                    entry.vmid.into(),
                    entry.guest_type.as_deref().into(),
                    entry.parent_node_name.as_deref().into(),
                    entry.is_up.into(),
                    entry.ha_state.as_deref().into(),
                    entry.onboot.into(),
                    snapshot.is_backed_up(entry).into(),
                    entry.is_template.into(),
                    entry.tags.as_deref().into(),
                    entry.lock.as_ref().map(|(state, _)| state.as_str()).into(),
                    entry.cpu_count.into(),
                    entry.storage_type.as_deref().into(),
                    entry.storage_content.as_deref().into(),
                    entry.is_shared.into(),
                    entry.subscription_level.as_deref().into(),
                    FingerprintPart::Bool(snapshot.is_native_push),
                ])
            },
        )
        .await;
    let Some(newest) = selection.due.iter().map(|entry| entry.observed_at).max() else {
        return false;
    };
    let written = async {
        upsert_resources(pool, project_id, cluster_id, snapshot, &selection.due).await?;
        if snapshot.is_native_push {
            proxmox_native::adopt_nodes(pool, project_id, cluster_id, newest).await;
        }
        update_latest_metrics(pool, project_id, cluster_id, &selection.due).await
    }
    .await;
    match written {
        Ok(()) => {
            selection.commit();
            true
        }
        Err(err) => {
            selection.release().await;
            tracing::warn!(
                "Proxmox snapshot writeback (inventory) failed for cluster {cluster_id}: {err}"
            );
            false
        }
    }
}

async fn flush_start_on_boot(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
    snapshot: &ProxmoxSnapshot,
) {
    let entries: Vec<ProxmoxEntry> = snapshot
        .entries
        .values()
        .filter(|entry| !entry.reports_status)
        .cloned()
        .collect();
    let selection = SnapshotThrottle::global()
        .filter_due(
            "proxmox-config-only",
            entries,
            |entry: &ProxmoxEntry| format!("{cluster_id}:{}:{}", entry.kind, entry.external_id),
            |entry: &ProxmoxEntry| {
                compute_fingerprint(&[
                    entry.onboot.into(),
                    entry.parent_node_name.as_deref().into(),
                ])
            },
        )
        .await;
    if selection.due.is_empty() {
        return;
    }
    match update_start_on_boot(pool, project_id, cluster_id, &selection.due).await {
        Ok(()) => selection.commit(),
        Err(err) => {
            selection.release().await;
            tracing::warn!(
                "Proxmox snapshot writeback (start-on-boot) failed for cluster {cluster_id}: {err}"
            );
        }
    }
}

/// `IS_SEEN_RUNNING_SINCE_POWER_TASK_READ`: the guest is seen running after its last power
/// task was read, so that task no longer says why it is down.
const IS_SEEN_RUNNING_SINCE_POWER_TASK_READ: &str =
    r#"(EXCLUDED."isUp" IS TRUE AND "ProxmoxResource"."powerTaskReadAt" <= EXCLUDED."lastSeenAt")"#;

/// `ProxmoxResourceService.bulkUpsert`.
async fn upsert_resources(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
    snapshot: &ProxmoxSnapshot,
    entries: &[ProxmoxEntry],
) -> Result<(), InventoryWriteError> {
    let project = parse_id(project_id)?;
    let cluster = parse_id(cluster_id)?;
    let kept: String = [
        "name",
        "vmid",
        "guestType",
        "parentNodeName",
        "isUp",
        "haState",
        "onboot",
        "isBackedUp",
        "uptimeSeconds",
        "isTemplate",
        "tags",
        "lockState",
        "cpuCount",
        "storageType",
        "storageContent",
        "isShared",
        "subscriptionLevel",
    ]
    .iter()
    .map(|column| {
        format!(r#""{column}" = COALESCE(EXCLUDED."{column}", "ProxmoxResource"."{column}"), "#)
    })
    .collect();
    let cleared: String = [
        "lastPowerTaskType",
        "lastPowerTaskUser",
        "lastPowerTaskStatus",
        "lastPowerTaskAt",
        "powerTaskReadAt",
    ]
    .iter()
    .map(|column| {
        format!(
            r#""{column}" = CASE WHEN {IS_SEEN_RUNNING_SINCE_POWER_TASK_READ} THEN NULL ELSE "ProxmoxResource"."{column}" END, "#
        )
    })
    .collect();
    for chunk in entries.chunks(UPSERT_BATCH_SIZE) {
        let mut query = QueryBuilder::<Postgres>::new(
            r#"INSERT INTO "ProxmoxResource" (
              "projectId", "proxmoxClusterId", "kind", "externalId",
              "name", "vmid", "guestType", "parentNodeName",
              "isUp", "haState", "onboot", "isBackedUp", "uptimeSeconds",
              "isTemplate", "tags", "lockState", "cpuCount", "storageType",
              "storageContent", "isShared", "subscriptionLevel",
              "lastSeenAt", "isNativePush", "version", "createdByActorType") "#,
        );
        query.push_values(chunk, |mut row, entry| {
            let short = |value: &Option<String>| value.as_deref().map(short_text);
            row.push_bind(project)
                .push_bind(cluster)
                .push_bind(entry.kind)
                .push_bind(short_text(&entry.external_id))
                .push_bind(short(&entry.name))
                .push_bind(int4(entry.vmid))
                .push_bind(short(&entry.guest_type))
                .push_bind(short(&entry.parent_node_name))
                .push_bind(entry.is_up)
                .push_bind(short(&entry.ha_state))
                .push_bind(entry.onboot)
                .push_bind(snapshot.is_backed_up(entry))
                .push_bind(int4(entry.uptime_seconds))
                .push_bind(entry.is_template)
                .push_bind(entry.tags.as_deref().map(long_text))
                .push_bind(entry.lock.as_ref().map(|(state, _)| short_text(state)))
                .push_bind(int4(entry.cpu_count))
                .push_bind(short(&entry.storage_type))
                .push_bind(short(&entry.storage_content))
                .push_bind(entry.is_shared)
                .push_bind(short(&entry.subscription_level))
                .push_bind(entry.observed_at)
                .push_bind(snapshot.is_native_push)
                .push_bind(0_i32)
                .push("'System'");
        });
        query.push(format!(
            r#" ON CONFLICT ("projectId", "proxmoxClusterId", "kind", "externalId") DO UPDATE SET
              {kept}"lastSeenAt" = EXCLUDED."lastSeenAt",
              "isNativePush" = EXCLUDED."isNativePush",
              "notReportingMarkedAt" = NULL,
              {cleared}"updatedAt" = now()
            WHERE EXCLUDED."lastSeenAt" >= "ProxmoxResource"."lastSeenAt""#
        ));
        query.build().execute(pool).await?;
    }
    Ok(())
}

/// `ProxmoxResourceService.bulkUpdateLatestMetrics`.
async fn update_latest_metrics(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
    entries: &[ProxmoxEntry],
) -> Result<(), InventoryWriteError> {
    let project = parse_id(project_id)?;
    let cluster = parse_id(cluster_id)?;
    for chunk in entries.chunks(UPSERT_BATCH_SIZE) {
        let mut query = QueryBuilder::<Postgres>::new(
            r#"UPDATE "ProxmoxResource" AS p SET
              "latestCpuPercent" = COALESCE(v."cpu", p."latestCpuPercent"),
              "latestMemoryBytes" = COALESCE(v."mem", p."latestMemoryBytes"),
              "maxMemoryBytes" = COALESCE(v."maxMem", p."maxMemoryBytes"),
              "latestMemoryPercent" = COALESCE(v."memPct", p."latestMemoryPercent"),
              "latestDiskBytes" = COALESCE(v."disk", p."latestDiskBytes"),
              "maxDiskBytes" = COALESCE(v."maxDisk", p."maxDiskBytes"),
              "metricsUpdatedAt" = v."observedAt",
              "updatedAt" = now()
            FROM ("#,
        );
        query.push_values(chunk, |mut row, entry| {
            row.push_bind(entry.kind)
                .push_bind(short_text(&entry.external_id))
                .push_bind(numeric(entry.cpu_percent))
                .push_unseparated("::numeric")
                .push_bind(int8(entry.memory_bytes))
                .push_bind(int8(entry.max_memory_bytes))
                .push_bind(numeric(entry.memory_percent()))
                .push_unseparated("::numeric")
                .push_bind(int8(entry.disk_bytes))
                .push_bind(int8(entry.max_disk_bytes))
                .push_bind(entry.observed_at);
        });
        query
            .push(
                r#") AS v("kind", "externalId", "cpu", "mem", "maxMem", "memPct", "disk", "maxDisk", "observedAt")
              WHERE p."projectId" = "#,
            )
            .push_bind(project)
            .push(r#" AND p."proxmoxClusterId" = "#)
            .push_bind(cluster)
            .push(
                r#" AND p."kind" = v."kind" AND p."externalId" = v."externalId"
                AND (p."metricsUpdatedAt" IS NULL OR v."observedAt" >= p."metricsUpdatedAt")"#,
            );
        query.build().execute(pool).await?;
    }
    Ok(())
}

/// `ProxmoxResourceService.bulkUpdateStartOnBoot`: what a guest's configuration says, on a
/// row it has already; it never makes one, nor says the guest was seen.
async fn update_start_on_boot(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
    entries: &[ProxmoxEntry],
) -> Result<(), InventoryWriteError> {
    let project = parse_id(project_id)?;
    let cluster = parse_id(cluster_id)?;
    let said: Vec<&ProxmoxEntry> = entries
        .iter()
        .filter(|entry| entry.onboot.is_some() || entry.parent_node_name.is_some())
        .collect();
    for chunk in said.chunks(UPSERT_BATCH_SIZE) {
        let mut query = QueryBuilder::<Postgres>::new(
            r#"UPDATE "ProxmoxResource" AS p SET
              "onboot" = COALESCE(v."onboot", p."onboot"),
              "parentNodeName" = COALESCE(v."parentNodeName", p."parentNodeName"),
              "updatedAt" = now()
            FROM ("#,
        );
        query.push_values(chunk, |mut row, entry| {
            row.push_bind(entry.kind)
                .push_bind(short_text(&entry.external_id))
                .push_bind(entry.onboot)
                .push_bind(entry.parent_node_name.as_deref().map(short_text));
        });
        query
            .push(r#") AS v("kind", "externalId", "onboot", "parentNodeName") WHERE p."projectId" = "#)
            .push_bind(project)
            .push(r#" AND p."proxmoxClusterId" = "#)
            .push_bind(cluster)
            .push(r#" AND p."kind" = v."kind" AND p."externalId" = v."externalId""#);
        query.build().execute(pool).await?;
    }
    Ok(())
}

/// `ProxmoxResourceService.recordGuestPowerTasks`: the last power task of each guest, why
/// a guest that is down went down. Never on a guest seen running since the task was read,
/// nor over a later read.
async fn record_power_tasks(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
    tasks: &BTreeMap<String, GuestPowerTask>,
) -> Result<(), InventoryWriteError> {
    if tasks.is_empty() {
        return Ok(());
    }
    let project = parse_id(project_id)?;
    let cluster = parse_id(cluster_id)?;
    let mut query = QueryBuilder::<Postgres>::new(
        r#"UPDATE "ProxmoxResource" AS p SET
          "lastPowerTaskType" = v."type",
          "lastPowerTaskUser" = v."user",
          "lastPowerTaskStatus" = v."status",
          "lastPowerTaskAt" = v."at",
          "powerTaskReadAt" = v."readAt",
          "updatedAt" = now()
        FROM ("#,
    );
    query.push_values(tasks, |mut row, (external_id, task)| {
        row.push_bind(short_text(external_id))
            .push_bind(task.task_type.as_deref().map(short_text))
            .push_bind(task.user.as_deref().map(short_text))
            .push_bind(task.status.as_deref().map(long_text))
            .push_bind(task.at)
            .push_bind(task.read_at);
    });
    query
        .push(
            r#") AS v("externalId", "type", "user", "status", "at", "readAt")
          WHERE p."projectId" = "#,
        )
        .push_bind(project)
        .push(r#" AND p."proxmoxClusterId" = "#)
        .push_bind(cluster)
        .push(
            r#" AND p."kind" = 'Guest' AND p."externalId" = v."externalId"
            AND p."deletedAt" IS NULL
            AND (p."powerTaskReadAt" IS NULL OR v."readAt" >= p."powerTaskReadAt")
            AND NOT (p."isUp" IS TRUE AND p."lastSeenAt" > v."readAt")"#,
        );
    query.build().execute(pool).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[tokio::test]
    async fn flush_resources_with_throttle_dedupes_unchanged_rows_and_releases_on_error(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        let cluster_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'pve-throttle', $2)"#,
        )
        .bind(project_id)
        .bind(format!("pve-throttle-proj-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ProxmoxCluster"
               ("_id", "projectId", "name", "slug", "aiRemediationMode", "isAiInvestigationEnabled", "isArchived", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'pve-throttle', $3, 'Disabled', FALSE, FALSE, 1, NOW(), NOW())"#,
        )
        .bind(cluster_id)
        .bind(project_id)
        .bind(format!("pve-throttle-{}", cluster_id.simple()))
        .execute(&pool)
        .await?;

        let now = Utc::now();
        let mut entry = ProxmoxEntry {
            kind: "Guest",
            external_id: "qemu/100".to_string(),
            name: Some("web-1".to_string()),
            vmid: Some(100.0),
            guest_type: Some("qemu".to_string()),
            parent_node_name: Some("pve1".to_string()),
            is_up: Some(true),
            ha_state: Some("started".to_string()),
            onboot: Some(true),
            uptime_seconds: Some(120.0),
            cpu_percent: Some(12.5),
            memory_bytes: None,
            max_memory_bytes: None,
            disk_bytes: None,
            max_disk_bytes: None,
            is_template: Some(false),
            tags: Some("prod".to_string()),
            lock: Some(("backup".to_string(), now)),
            cpu_count: Some(2.0),
            storage_type: None,
            storage_content: None,
            is_shared: None,
            subscription_level: None,
            reports_status: true,
            observed_at: now,
        };
        let mut snap = ProxmoxSnapshot::default();
        snap.entries
            .insert("Guest\0qemu/100".to_string(), entry.clone());

        let throttle = SnapshotThrottle::new(60_000, None);
        let project_str = project_id.to_string();
        let cluster_str = cluster_id.to_string();

        // First flush writes and commits to the throttle window.
        assert!(flush_resources_with(&pool, &project_str, &cluster_str, &snap, &throttle).await);
        // Identical snapshot within the throttle window is skipped.
        assert!(!flush_resources_with(&pool, &project_str, &cluster_str, &snap, &throttle).await);

        // Changing a fingerprinted attribute makes the row due again.
        entry.is_up = Some(false);
        snap.entries.insert("Guest\0qemu/100".to_string(), entry);
        assert!(flush_resources_with(&pool, &project_str, &cluster_str, &snap, &throttle).await);

        // Write error releases the throttle claim and returns false.
        assert!(!flush_resources_with(&pool, "bad-uuid", &cluster_str, &snap, &throttle).await);
        Ok(())
    }
}
