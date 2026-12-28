//! What a storage array holds (`StorageArrayResource`): its volumes, hosts, pools, parts
//! and ports, read from the series its vendor's exporter sends as Node's ingest read them
//! (`StorageArraySnapshotScan`, the `StorageArray/**` extractors,
//! `flushStorageArraySnapshotBuffers` and `StorageArrayResourceService`), and the array's
//! own capacity, alerts and counts.
//!
//! Each vendor's series are read by a module of its own; [`platforms`] says which series
//! those are and what they list whole. A count of a kind is kept only when the exporter
//! lists the kind whole: a part of a list says nothing of how many there are.

mod hpe;
mod ontap;
pub mod platforms;
mod power_max;
mod power_scale;
mod power_store;
mod pure;

use super::container_host::{parse_id, InventoryWriteError};
use super::heartbeat::{self, count_value, Extras, MetadataValue, STORAGE_ARRAY};
use super::snapshot::{for_each_reading, int8, keep_first, numeric, text_label, Reading};
use super::snapshot_throttle::{compute_fingerprint, FingerprintPart, SnapshotThrottle};
use super::{attributes_of, long_text, short_text, slot, UPSERT_BATCH_SIZE};
use crate::otlp_codec::ResourceMetrics;
use crate::pipelines::trim_js;
use chrono::{DateTime, Utc};
use platforms::Platform;
use regex_automata::meta::Regex;
use serde_json::{Map, Value};
use sqlx::types::Json;
use sqlx::{PgPool, Postgres, QueryBuilder};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

const VOLUME: &str = "Volume";
const HOST: &str = "Host";
const POD: &str = "Pod";
const HARDWARE: &str = "Hardware";
const DRIVE: &str = "Drive";
const CONTROLLER: &str = "Controller";
const NETWORK_INTERFACE: &str = "NetworkInterface";
const DIRECTORY: &str = "Directory";
const FILE_SYSTEM: &str = "FileSystem";
const BUCKET: &str = "Bucket";

/// `StorageArrayMetricUnitUtil.getStoredUnit`: the unit a metric is catalogued with - the
/// one it declares, else the one its exporter means by it.
pub fn stored_unit<'a>(metric: &str, declared: Option<&'a str>) -> Option<&'a str> {
    declared
        .filter(|unit| !trim_js(unit).is_empty())
        .or_else(|| {
            metric
                .starts_with("netapp_")
                .then(|| ontap::unit_of(metric))
                .flatten()
        })
}

/// The label an exporter names the endpoint a series was scraped from by.
const SCRAPE_ENDPOINT_LABEL: &str = "scrape_endpoint";

/// A pattern read of a label.
type Pattern = LazyLock<Option<Regex>>;

/// The `index`th group of `pattern` in `text`.
fn group<'t>(pattern: &Pattern, text: &'t str, index: usize) -> Option<&'t str> {
    let pattern = pattern.as_ref()?;
    let mut captures = pattern.create_captures();
    pattern.captures(text, &mut captures);
    text.get(captures.get_group(index)?.range())
}

/// A number as `JSON.stringify` writes it: a whole one without a fraction.
fn number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        // Whole and in range, checked above.
        #[allow(clippy::cast_possible_truncation)]
        return Value::from(value as i64);
    }
    Value::from(value)
}

/// Never below zero.
fn positive(value: f64) -> f64 {
    value.max(0.0)
}

/// Whole, and never below zero.
fn whole(value: f64) -> f64 {
    value.trunc().max(0.0)
}

/// A reading that is nothing when it is below zero.
fn unless_negative(value: f64) -> Option<f64> {
    (value >= 0.0).then_some(value)
}

fn lower(value: Option<&str>) -> Option<String> {
    value.map(str::to_lowercase)
}

fn owned(value: Option<&str>) -> Option<String> {
    value.map(str::to_string)
}

/// Keeps the first name an array says of itself.
fn first_said(kept: &mut Option<String>, said: Option<&str>) {
    if kept.is_none() {
        *kept = owned(said);
    }
}

/// One object of an array as a request's readings say it
/// (`StorageArrayResourceBufferEntry`).
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// `kind`.
    pub kind: &'static str,
    /// `externalId`.
    pub external_id: String,
    /// `name`.
    pub name: Option<String>,
    /// `status`.
    pub status: Option<String>,
    /// `statusDetail`.
    pub status_detail: Option<String>,
    /// `componentType`.
    pub component_type: Option<String>,
    /// `model`.
    pub model: Option<String>,
    /// `firmwareVersion`.
    pub firmware_version: Option<String>,
    /// `groupName`.
    pub group_name: Option<String>,
    /// `capacityBytes`.
    pub capacity_bytes: Option<f64>,
    /// `usedBytes`.
    pub used_bytes: Option<f64>,
    /// `dataReductionRatio`.
    pub data_reduction_ratio: Option<f64>,
    /// `readLatencyUsec`.
    pub read_latency_usec: Option<f64>,
    /// `writeLatencyUsec`.
    pub write_latency_usec: Option<f64>,
    /// `readIops`.
    pub read_iops: Option<f64>,
    /// `writeIops`.
    pub write_iops: Option<f64>,
    /// `readBytesPerSec`.
    pub read_bytes_per_sec: Option<f64>,
    /// `writeBytesPerSec`.
    pub write_bytes_per_sec: Option<f64>,
    /// `temperatureCelsius`.
    pub temperature_celsius: Option<f64>,
    /// `replicationLagMs`.
    pub replication_lag_ms: Option<f64>,
    /// `connectionCount`.
    pub connection_count: Option<f64>,
    /// `details`: what only its kind, or its vendor, says.
    pub details: Map<String, Value>,
    /// The latest of its readings.
    pub observed_at: DateTime<Utc>,
    /// A volume nothing but a host's connection to it was said of.
    from_connections_only: bool,
}

impl Entry {
    /// `emptyStorageArrayResourceEntry`.
    fn new(kind: &'static str, external_id: &str, observed_at: DateTime<Utc>) -> Self {
        Self {
            kind,
            external_id: external_id.to_string(),
            name: None,
            status: None,
            status_detail: None,
            component_type: None,
            model: None,
            firmware_version: None,
            group_name: None,
            capacity_bytes: None,
            used_bytes: None,
            data_reduction_ratio: None,
            read_latency_usec: None,
            write_latency_usec: None,
            read_iops: None,
            write_iops: None,
            read_bytes_per_sec: None,
            write_bytes_per_sec: None,
            temperature_celsius: None,
            replication_lag_ms: None,
            connection_count: None,
            details: Map::new(),
            observed_at,
            from_connections_only: false,
        }
    }

    fn detail(&mut self, key: &str, value: impl Into<Value>) {
        self.details.insert(key.to_string(), value.into());
    }

    /// Keeps what a label says, when it says something.
    fn label(&mut self, key: &str, value: Option<&str>) {
        if let Some(value) = value {
            self.detail(key, value);
        }
    }

    fn number(&mut self, key: &str, value: f64) {
        self.detail(key, number(value));
    }

    /// A reading that is `null` when it is below zero.
    fn number_unless_negative(&mut self, key: &str, value: f64) {
        self.detail(key, unless_negative(value).map_or(Value::Null, number));
    }

    fn text_of(&self, key: &str) -> Option<&str> {
        self.details
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
    }

    fn number_of(&self, key: &str) -> Option<f64> {
        self.details.get(key).and_then(Value::as_f64)
    }

    fn flag_of(&self, key: &str) -> Option<bool> {
        self.details.get(key).and_then(Value::as_bool)
    }

    /// The columns of an object's reads and writes, by what its series' names end in.
    fn performance(&mut self, names: [&str; 6], metric: &str, value: f64) {
        let columns = [
            &mut self.read_latency_usec,
            &mut self.write_latency_usec,
            &mut self.read_iops,
            &mut self.write_iops,
            &mut self.read_bytes_per_sec,
            &mut self.write_bytes_per_sec,
        ];
        for (name, column) in names.into_iter().zip(columns) {
            if metric.ends_with(name) {
                *column = Some(positive(value));
                return;
            }
        }
    }

    /// Whether it has a number to show: what `metricsUpdatedAt` dates.
    fn has_a_number(&self) -> bool {
        [
            self.capacity_bytes,
            self.used_bytes,
            self.data_reduction_ratio,
            self.read_latency_usec,
            self.write_latency_usec,
            self.read_iops,
            self.write_iops,
            self.read_bytes_per_sec,
            self.write_bytes_per_sec,
            self.temperature_celsius,
            self.replication_lag_ms,
        ]
        .iter()
        .flatten()
        .any(|number| number.is_finite())
    }
}

/// How bad an open alert is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Severity {
    Critical,
    Warning,
    Other,
}

impl Severity {
    /// A `severity` label's, in any case.
    fn of(label: Option<&str>) -> Self {
        match lower(label).as_deref() {
            Some("critical") => Self::Critical,
            Some("warning") => Self::Warning,
            _ => Self::Other,
        }
    }
}

/// What a request says of one array (`StorageArraySnapshotBufferEntry`), and its objects.
#[derive(Debug, Clone, Default)]
pub struct ArraySnapshot {
    /// The platform its series are of.
    platform: Option<&'static Platform>,
    /// The `storage.system` its collector says.
    declared_system: Option<String>,
    reported_name: Option<String>,
    system_id: Option<String>,
    os_name: Option<String>,
    os_version: Option<String>,
    /// The endpoint that sends its alerts was scraped, whether or not one is open.
    saw_alerts: bool,
    open_alerts: BTreeSet<String>,
    critical_alerts: BTreeSet<String>,
    warning_alerts: BTreeSet<String>,
    capacity_bytes: Option<f64>,
    empty_bytes: Option<f64>,
    utilization_percent: Option<f64>,
    data_reduction_ratio: Option<f64>,
    /// The kinds the request lists whole.
    complete_kinds: BTreeSet<&'static str>,
    volumes_by_host: BTreeMap<String, BTreeSet<String>>,
    hosts_by_volume: BTreeMap<String, BTreeSet<String>>,
    connections_observed_at: Option<DateTime<Utc>>,
    entries: BTreeMap<(&'static str, String), Entry>,
    power_store: power_store::Batch,
    /// The Harvest objects ONTAP's exporter listed.
    harvested: BTreeSet<String>,
}

impl ArraySnapshot {
    /// `bufferStorageArraySnapshotMetric`: one reading of the array.
    fn observe(&mut self, reading: &Reading<'_>) {
        if reading.is_stale {
            return;
        }
        let Some(platform) = Platform::reading(reading.metric, self.declared_system.as_deref())
        else {
            return;
        };
        self.platform.get_or_insert(platform);
        (platform.read)(reading, self);
    }

    /// Folds what `say` says of one object into its row.
    fn row(
        &mut self,
        reading: &Reading<'_>,
        kind: &'static str,
        external_id: &str,
        say: impl FnOnce(&mut Entry),
    ) {
        let mut patch = Entry::new(kind, external_id, reading.observed_at);
        say(&mut patch);
        self.fold(patch);
    }

    /// `markScrapedEndpoint`: an endpoint's scrape lists its kinds whole.
    fn scraped(&mut self, endpoint: Option<&str>, platform: &Platform) {
        let Some(endpoint) = endpoint else {
            return;
        };
        self.saw_alerts |= platforms::tells_of_the_array(endpoint);
        self.complete_kinds
            .extend(platform.kinds_listed_by(endpoint));
    }

    fn open_alert(&mut self, key: String, severity: Severity) {
        match severity {
            Severity::Critical => self.critical_alerts.insert(key.clone()),
            Severity::Warning => self.warning_alerts.insert(key.clone()),
            Severity::Other => false,
        };
        self.open_alerts.insert(key);
    }

    /// `recordHostVolumeConnection`: a host, and a volume it may read.
    fn connect(&mut self, host: &str, volume: Option<&str>, observed_at: DateTime<Utc>) {
        let volumes = slot(&mut self.volumes_by_host, host);
        if let Some(volume) = volume {
            volumes.insert(volume.to_string());
            slot(&mut self.hosts_by_volume, volume).insert(host.to_string());
        }
        self.connections_observed_at = self.connections_observed_at.max(Some(observed_at));
    }

    /// `foldStorageArrayResourceSnapshot`.
    fn fold(&mut self, patch: Entry) {
        let key = (patch.kind, patch.external_id.clone());
        let Some(existing) = self.entries.get_mut(&key) else {
            self.entries.insert(key, patch);
            return;
        };
        let newer = patch.observed_at >= existing.observed_at;
        keep_first!(
            existing,
            patch,
            name,
            component_type,
            model,
            firmware_version,
            group_name
        );
        // A pod with several links is as far behind as its worst one, and reads as that
        // link does.
        let is_a_link = patch.replication_lag_ms.is_some();
        let is_the_worst_link =
            is_a_link && patch.replication_lag_ms >= existing.replication_lag_ms;
        let tells_the_status = if is_a_link {
            is_the_worst_link
        } else {
            newer || existing.status.is_none()
        };
        if tells_the_status && patch.status.is_some() {
            existing.status.clone_from(&patch.status);
        }
        macro_rules! keep_latest {
            ($($field:ident),+ $(,)?) => {
                $(
                    if patch.$field.is_some() && (newer || existing.$field.is_none()) {
                        existing.$field = patch.$field.clone();
                    }
                )+
            };
        }
        keep_latest!(
            status_detail,
            capacity_bytes,
            used_bytes,
            data_reduction_ratio,
            read_latency_usec,
            write_latency_usec,
            read_iops,
            write_iops,
            read_bytes_per_sec,
            write_bytes_per_sec,
            temperature_celsius,
            connection_count,
        );
        if is_the_worst_link {
            existing.replication_lag_ms = patch.replication_lag_ms;
        }
        for (key, said) in patch.details {
            let replaces = match existing.details.get(&key) {
                None => true,
                Some(_) if is_a_link => is_the_worst_link,
                // A mediator one controller cannot reach is not reached, whatever the other says.
                Some(kept) if key == "mediatorStatus" => {
                    said != "online" && (kept == "online" || newer)
                }
                Some(_) => newer,
            };
            if replaces {
                existing.details.insert(key, said);
            }
        }
        existing.observed_at = existing.observed_at.max(patch.observed_at);
    }

    /// `getStorageArrayResourceRows`: the rows once the whole request is read, with how many
    /// hosts each volume is connected to and how many volumes each host may read.
    fn finish(&mut self) {
        if let Some(finish) = self.platform.and_then(|platform| platform.finish) {
            finish(self);
        }
        let Some(observed_at) = self.connections_observed_at else {
            return;
        };
        for volume in self.hosts_by_volume.keys() {
            self.entries
                .entry((VOLUME, volume.clone()))
                .or_insert_with(|| Entry {
                    name: Some(volume.clone()),
                    from_connections_only: true,
                    ..Entry::new(VOLUME, volume, observed_at)
                });
        }
        for entry in self.entries.values_mut() {
            let connections = match entry.kind {
                HOST => &self.volumes_by_host,
                VOLUME => &self.hosts_by_volume,
                _ => continue,
            };
            entry.connection_count =
                Some(connections.get(&entry.external_id).map_or(0, BTreeSet::len) as f64);
        }
    }

    /// `getVolumeConnectionCounts`: how many hosts each connected volume is connected to;
    /// none when the request does not list the hosts whole, or lists them without what they
    /// are connected to.
    fn volume_connections(&self) -> Option<BTreeMap<&str, usize>> {
        let lists_hosts = self.complete_kinds.contains(HOST)
            && (self.connections_observed_at.is_some() || !self.has_any(HOST));
        lists_hosts.then(|| {
            self.hosts_by_volume
                .iter()
                .filter(|(_, hosts)| !hosts.is_empty())
                .map(|(volume, hosts)| (volume.as_str(), hosts.len()))
                .collect()
        })
    }

    fn has_any(&self, kind: &str) -> bool {
        self.entries.values().any(|entry| entry.kind == kind)
    }

    fn count(&self, kind: &str) -> usize {
        self.entries
            .values()
            .filter(|entry| entry.kind == kind && !entry.from_connections_only)
            .count()
    }

    /// `deriveStorageArrayCountsByKind`: how many of each kind the request lists whole.
    fn counts_by_kind(&self) -> Option<Map<String, Value>> {
        if self.complete_kinds.is_empty() {
            return None;
        }
        Some(
            self.complete_kinds
                .iter()
                .map(|kind| ((*kind).to_string(), Value::from(self.count(kind))))
                .collect(),
        )
    }

    /// `deriveStorageArraySnapshotExtras`, in the order `StorageArrayService` writes them.
    fn extras(&self) -> Extras {
        // To the mebibyte: an array's free space moves with every write.
        const MIB: f64 = 1024.0 * 1024.0;
        let to_mib = |bytes: f64| (bytes / MIB).round() * MIB;
        let round2 = |value: f64| (value * 100.0).round() / 100.0;
        let used_bytes = self.capacity_bytes.and_then(|capacity| {
            self.empty_bytes
                .map(|empty| positive(capacity - empty))
                .or_else(|| {
                    self.utilization_percent
                        .map(|percent| capacity * percent.min(100.0) / 100.0)
                })
        });
        let used_percent = self.utilization_percent.or_else(|| {
            let capacity = self.capacity_bytes.filter(|capacity| *capacity > 0.0)?;
            Some(positive(capacity - self.empty_bytes?) / capacity * 100.0)
        });

        let hardware_kinds = self
            .platform
            .map_or(&[HARDWARE, DRIVE, CONTROLLER][..], |platform| {
                platform.hardware_kinds
            });
        let lists_hardware = [HARDWARE, DRIVE, CONTROLLER]
            .iter()
            .chain(hardware_kinds)
            .any(|kind| self.complete_kinds.contains(kind));
        let mut unhealthy_parts = BTreeSet::new();
        let mut is_a_part_broken = false;
        if let Some(platform) = self.platform.filter(|_| lists_hardware) {
            for part in self.entries.values() {
                let Some(status) = part
                    .status
                    .as_deref()
                    .filter(|_| hardware_kinds.contains(&part.kind))
                else {
                    continue;
                };
                if platform.is_unhealthy(status) {
                    unhealthy_parts.insert(part.external_id.to_lowercase());
                }
                is_a_part_broken |= platform.is_critical(status);
            }
        }
        let reports_alerts = self.platform.is_none_or(|platform| platform.reports_alerts);
        let health = ((self.saw_alerts || !reports_alerts) && lists_hardware).then_some(
            if !self.critical_alerts.is_empty() || is_a_part_broken {
                2
            } else if !self.warning_alerts.is_empty() || !unhealthy_parts.is_empty() {
                1
            } else {
                0
            },
        );

        // A `storage.system` OneUptime does not know is kept as its collector says it.
        let system = match (self.platform, self.declared_system.as_deref()) {
            (Some(platform), _) => Some(platform.system),
            (None, Some(declared)) if Platform::of(declared).is_none() => Some(declared),
            _ => None,
        };
        let text = |value: Option<&str>| value.map(|text| MetadataValue::Text(short_text(text)));
        let bytes = |value: Option<f64>| int8(value.map(to_mib)).map(MetadataValue::Bigint);
        let ratio = |value: Option<f64>| value.map(round2).map(MetadataValue::Number);
        let alerts = |keys: &BTreeSet<String>| self.saw_alerts.then(|| count_value(keys.len()));
        let listed = |kind: &str| {
            self.complete_kinds
                .contains(kind)
                .then(|| count_value(self.count(kind)))
        };
        vec![
            ("storageSystem", text(system)),
            ("reportedName", text(self.reported_name.as_deref())),
            ("systemId", text(self.system_id.as_deref())),
            ("osName", text(self.os_name.as_deref())),
            ("osVersion", text(self.os_version.as_deref())),
            ("agentVersion", None),
            ("capacityBytes", bytes(self.capacity_bytes)),
            ("usedBytes", bytes(used_bytes)),
            ("capacityUsedPercent", ratio(used_percent)),
            ("dataReductionRatio", ratio(self.data_reduction_ratio)),
            ("openAlertCount", alerts(&self.open_alerts)),
            ("criticalAlertCount", alerts(&self.critical_alerts)),
            ("warningAlertCount", alerts(&self.warning_alerts)),
            ("volumeCount", listed(VOLUME)),
            ("hostCount", listed(HOST)),
            ("podCount", listed(POD)),
            ("fileSystemCount", listed(FILE_SYSTEM)),
            ("bucketCount", listed(BUCKET)),
            ("hardwareComponentCount", listed(HARDWARE)),
            (
                "unhealthyHardwareCount",
                lists_hardware.then(|| count_value(unhealthy_parts.len())),
            ),
            ("healthStatus", health.map(MetadataValue::Integer)),
        ]
    }
}

/// What a request says of the storage arrays, by array row id.
#[derive(Debug, Default)]
pub struct StorageArrayInventory {
    arrays: BTreeMap<String, ArraySnapshot>,
}

impl StorageArrayInventory {
    /// Whether it holds nothing to write.
    pub fn is_empty(&self) -> bool {
        self.arrays.is_empty()
    }

    /// Reads one resource's metrics of the array `array_id`.
    pub fn observe(
        &mut self,
        array_id: &str,
        resource_metrics: &ResourceMetrics,
        received_at: DateTime<Utc>,
    ) {
        let array = slot(&mut self.arrays, array_id);
        if let Some(declared) = text_label(attributes_of(resource_metrics), "storage.system")
            .and_then(platforms::normalize_system)
        {
            array.declared_system = Some(declared);
        }
        for_each_reading(resource_metrics, received_at, |reading| {
            array.observe(reading);
        });
    }

    /// `flushStorageArraySnapshotBuffers`. Never fails: a failure is logged.
    pub async fn flush(self, pool: &PgPool, project_id: &str) {
        let throttle = SnapshotThrottle::global();
        for (array_id, mut array) in self.arrays {
            array.finish();
            let extras = array.extras();
            let counts = array.counts_by_kind();
            let connections = array.volume_connections().map(|connections| {
                connections
                    .into_iter()
                    .map(|(volume, hosts)| (volume.to_string(), Value::from(hosts)))
                    .collect::<Map<String, Value>>()
            });
            flush_entries(&throttle, pool, project_id, &array_id, array.entries).await;
            if let Some(connections) = connections {
                let written = write_when_changed(
                    &throttle,
                    "storage-array-vol-conn",
                    &array_id,
                    &Value::Object(connections.clone()),
                    write_volume_connections(pool, &array_id, &connections),
                )
                .await;
                if let Err(err) = written {
                    tracing::warn!(
                        "Storage array snapshot writeback (volume connections) failed for storage array {array_id}: {err}"
                    );
                }
            }
            if extras.iter().any(|(_, value)| value.is_some()) {
                heartbeat::write_extras(pool, &STORAGE_ARRAY, &array_id, &extras).await;
            }
            if let Some(counts) = counts.map(Value::Object) {
                let written = write_when_changed(
                    &throttle,
                    "storage-array-counts",
                    &array_id,
                    &counts,
                    merge_counts(pool, &array_id, &counts),
                )
                .await;
                if let Err(err) = written {
                    tracing::warn!(
                        "Storage array snapshot writeback (counts by kind) failed for storage array {array_id}: {err}"
                    );
                }
            }
        }
    }
}

async fn flush_entries(
    throttle: &SnapshotThrottle,
    pool: &PgPool,
    project_id: &str,
    array_id: &str,
    entries: BTreeMap<(&'static str, String), Entry>,
) {
    let selection = throttle
        .filter_due(
            "storage-array-resource",
            entries.into_values().collect(),
            |entry: &Entry| format!("{array_id}:{}:{}", entry.kind, entry.external_id),
            |entry: &Entry| {
                compute_fingerprint(&[
                    entry.name.as_deref().into(),
                    entry.status.as_deref().into(),
                    entry.status_detail.as_deref().into(),
                    entry.component_type.as_deref().into(),
                    entry.model.as_deref().into(),
                    entry.firmware_version.as_deref().into(),
                    entry.group_name.as_deref().into(),
                    entry.connection_count.into(),
                ])
            },
        )
        .await;
    if selection.due.is_empty() {
        return;
    }
    match write_entries(pool, project_id, array_id, &selection.due).await {
        Ok(()) => selection.commit(),
        Err(err) => {
            selection.release().await;
            tracing::warn!(
                "Storage array snapshot writeback (inventory) failed for storage array {array_id}: {err}"
            );
        }
    }
}

/// Runs `write` when `said` is not what was last written of the array, or that is a window
/// ago (`IngestSnapshotThrottle.shouldWrite`).
async fn write_when_changed(
    throttle: &SnapshotThrottle,
    namespace: &str,
    array_id: &str,
    said: &Value,
    write: impl std::future::Future<Output = Result<(), InventoryWriteError>>,
) -> Result<(), InventoryWriteError> {
    let selection = throttle
        .filter_due(
            namespace,
            vec![()],
            |()| array_id.to_string(),
            |()| compute_fingerprint(&[FingerprintPart::Json(said)]),
        )
        .await;
    if selection.due.is_empty() {
        return Ok(());
    }
    let written = write.await;
    match &written {
        Ok(()) => selection.commit(),
        Err(_) => selection.release().await,
    }
    written
}

/// `StorageArrayResourceService.bulkUpsert`.
pub async fn write_entries(
    pool: &PgPool,
    project_id: &str,
    array_id: &str,
    entries: &[Entry],
) -> Result<(), InventoryWriteError> {
    let project = parse_id(project_id)?;
    let array = parse_id(array_id)?;
    // Two whose ids are the same once clamped are one row: the one seen last.
    let mut rows: BTreeMap<(&str, String), &Entry> = BTreeMap::new();
    for entry in entries {
        let kept = rows
            .entry((entry.kind, long_text(&entry.external_id)))
            .or_insert(entry);
        if entry.observed_at >= kept.observed_at {
            *kept = entry;
        }
    }
    let rows: Vec<((&str, String), &Entry)> = rows.into_iter().collect();
    for chunk in rows.chunks(UPSERT_BATCH_SIZE) {
        let mut query = QueryBuilder::<Postgres>::new(
            r#"INSERT INTO "StorageArrayResource" AS r (
              "projectId", "storageArrayId", "kind", "externalId", "name", "status",
              "statusDetail", "componentType", "model", "firmwareVersion", "groupName",
              "capacityBytes", "usedBytes", "dataReductionRatio", "readLatencyUsec",
              "writeLatencyUsec", "readIops", "writeIops", "readBytesPerSec",
              "writeBytesPerSec", "temperatureCelsius", "replicationLagMs", "connectionCount",
              "details", "metricsUpdatedAt", "lastSeenAt", "version", "createdByActorType") "#,
        );
        query.push_values(chunk, |mut row, ((kind, external_id), entry)| {
            let short = |value: &Option<String>| value.as_deref().map(short_text);
            let long = |value: &Option<String>| value.as_deref().map(long_text);
            let bytes = |value: Option<f64>| int8(value.filter(|bytes| *bytes >= 0.0));
            row.push_bind(project)
                .push_bind(array)
                .push_bind(*kind)
                .push_bind(external_id)
                .push_bind(long(&entry.name))
                .push_bind(short(&entry.status))
                .push_bind(short(&entry.status_detail))
                .push_bind(short(&entry.component_type))
                .push_bind(short(&entry.model))
                .push_bind(short(&entry.firmware_version))
                .push_bind(long(&entry.group_name))
                .push_bind(bytes(entry.capacity_bytes))
                .push_bind(bytes(entry.used_bytes));
            for value in [
                entry.data_reduction_ratio,
                entry.read_latency_usec,
                entry.write_latency_usec,
                entry.read_iops,
                entry.write_iops,
                entry.read_bytes_per_sec,
                entry.write_bytes_per_sec,
                entry.temperature_celsius,
                entry.replication_lag_ms,
            ] {
                row.push_bind(numeric(value)).push_unseparated("::numeric");
            }
            row.push_bind(connection_count(entry.connection_count))
                .push_bind((!entry.details.is_empty()).then_some(Json(&entry.details)))
                .push_bind(entry.has_a_number().then_some(entry.observed_at))
                .push_bind(entry.observed_at)
                .push_bind(0_i32)
                .push("'System'");
        });
        query.push(
            r#" ON CONFLICT ("projectId", "storageArrayId", "kind", "externalId") DO UPDATE SET "#,
        );
        for column in [
            "name",
            "status",
            "statusDetail",
            "componentType",
            "model",
            "firmwareVersion",
            "groupName",
            "capacityBytes",
            "usedBytes",
            "dataReductionRatio",
            "readLatencyUsec",
            "writeLatencyUsec",
            "readIops",
            "writeIops",
            "readBytesPerSec",
            "writeBytesPerSec",
            "temperatureCelsius",
            "replicationLagMs",
            "connectionCount",
            "details",
            "metricsUpdatedAt",
        ] {
            query.push(format!(
                r#""{column}" = COALESCE(EXCLUDED."{column}", r."{column}"), "#
            ));
        }
        query.push(
            r#""lastSeenAt" = EXCLUDED."lastSeenAt", "updatedAt" = now()
            WHERE EXCLUDED."lastSeenAt" >= r."lastSeenAt""#,
        );
        query.build().execute(pool).await?;
    }
    Ok(())
}

/// `countOrNull`.
fn connection_count(count: Option<f64>) -> Option<i32> {
    let count = count.filter(|count| *count >= 0.0)?;
    super::snapshot::int4(Some(count.min(f64::from(i32::MAX))))
}

/// `setVolumeConnectionCounts` and `resetVolumeConnectionCounts`: a volume no host is
/// connected to any more has none.
async fn write_volume_connections(
    pool: &PgPool,
    array_id: &str,
    connections: &Map<String, Value>,
) -> Result<(), InventoryWriteError> {
    let array = parse_id(array_id)?;
    let volumes: Vec<String> = connections.keys().map(|name| long_text(name)).collect();
    let counts: Vec<i32> = connections
        .values()
        .map(|count| connection_count(count.as_f64()).unwrap_or_default())
        .collect();
    sqlx::query(
        r#"UPDATE "StorageArrayResource" AS r
           SET "connectionCount" = v."count", "updatedAt" = now()
           FROM unnest($2::text[], $3::integer[]) AS v("externalId", "count")
           WHERE r."storageArrayId" = $1 AND r."kind" = $4 AND r."externalId" = v."externalId"
             AND r."connectionCount" IS DISTINCT FROM v."count""#,
    )
    .bind(array)
    .bind(&volumes)
    .bind(&counts)
    .bind(VOLUME)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"UPDATE "StorageArrayResource" SET "connectionCount" = 0, "updatedAt" = now()
           WHERE "storageArrayId" = $1 AND "kind" = $3 AND "externalId" <> ALL($2::text[])
             AND "connectionCount" IS DISTINCT FROM 0"#,
    )
    .bind(array)
    .bind(&volumes)
    .bind(VOLUME)
    .execute(pool)
    .await?;
    Ok(())
}

/// `StorageArrayService.mergeCountsByKind`: the counts this request says, beside those of
/// the kinds another endpoint's scrape lists.
async fn merge_counts(
    pool: &PgPool,
    array_id: &str,
    counts: &Value,
) -> Result<(), InventoryWriteError> {
    sqlx::query(
        r#"UPDATE "StorageArray" SET "countsByKind" = COALESCE("countsByKind", '{}'::jsonb) || $2
           WHERE "_id" IN (
             SELECT "_id" FROM "StorageArray"
             WHERE "_id" = $1 AND "deletedAt" IS NULL
               AND NOT (COALESCE("countsByKind", '{}'::jsonb) @> $2)
             FOR UPDATE SKIP LOCKED
           )"#,
    )
    .bind(parse_id(array_id)?)
    .bind(counts)
    .execute(pool)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests;
